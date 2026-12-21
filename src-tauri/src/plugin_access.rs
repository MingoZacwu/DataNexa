use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const WINDOW: Duration = Duration::from_secs(60);
const RETENTION: Duration = Duration::from_secs(120);
const COOLDOWN: Duration = Duration::from_secs(5);
const MAX_TERMINAL: usize = 64;
const EVENT_CAPACITY: usize = 128;

#[derive(Clone, Debug)]
pub enum PluginEvent {
    GrantUpdated {
        grant_id: String,
        revision: u64,
        status: String,
        expires_at: DateTime<Utc>,
    },
    GrantRevoked {
        grant_id: String,
    },
    CatalogChanged,
    WriteStatusChanged {
        grant_id: String,
        status: crate::write_operations::WriteStatus,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessError {
    pub code: &'static str,
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for AccessError {}

fn error(code: &'static str) -> AccessError {
    AccessError { code }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginGrant {
    pub id: String,
    pub agent_name: String,
    pub plugin_name: String,
    pub plugin_version: String,
    pub agent_version: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub status: String,
    pub denied_connections: Vec<String>,
    pub denied_tools: Vec<String>,
    pub logs_allowed: bool,
    pub write_grants: BTreeMap<String, Vec<String>>,
    pub revision: u64,
}

impl PluginGrant {
    pub fn is_active(&self) -> bool {
        self.status == "active" && self.expires_at > Utc::now()
    }

    /// Deleted grants are kept as name-only tombstones so audit history can
    /// still resolve the plugin that produced an event.
    pub fn is_deleted(&self) -> bool {
        self.status == "revoked"
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredGrant {
    grant: PluginGrant,
    authorization_id: String,
    plugin_id: String,
    digest: [u8; 32],
}

#[derive(Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum GrantUpdate {
    Delete,
    Rename { name: String },
    SetEnabled { enabled: bool },
    SetConnection {
        connection_id: String,
        allowed: bool,
    },
    SetTool {
        tool_name: String,
        allowed: bool,
    },
    SetLogs {
        allowed: bool,
    },
    SetWrite {
        connection_id: String,
        operation: String,
        allowed: bool,
    },
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationInput {
    pub agent_name: String,
    pub agent_version: Option<String>,
    pub plugin_id: String,
    pub plugin_name: String,
    pub plugin_version: String,
    pub client_request_id: String,
    pub poll_challenge: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuthorizationReceipt {
    pub authorization_id: String,
    pub status: &'static str,
    pub expires_at: DateTime<Utc>,
    pub poll_after_ms: u64,
}

#[derive(Clone, Serialize)]
pub struct CredentialReceipt {
    pub grant_id: String,
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
}

impl Drop for CredentialReceipt {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.access_token);
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AuthorizationPrompt {
    pub authorization_id: String,
    pub agent_name: String,
    pub plugin_name: String,
    pub agent_version: Option<String>,
    pub plugin_version: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(PartialEq, Eq)]
enum Phase {
    Pending,
    Approved,
    Denied,
    Expired,
    Cancelled,
    Activated,
}

struct Attempt {
    input: AuthorizationInput,
    challenge: [u8; 32],
    phase: Phase,
    deadline: Instant,
    expires_at: DateTime<Utc>,
    finished: Option<Instant>,
    credential: Option<CredentialReceipt>,
    cancellation: CancellationToken,
}

impl Attempt {
    fn live(&self) -> bool {
        self.finished.is_none()
    }

    fn finish(&mut self, phase: Phase, now: Instant) {
        self.phase = phase;
        self.finished = Some(now);
        self.credential = None;
    }

    fn receipt(&self, id: &str) -> AuthorizationReceipt {
        AuthorizationReceipt {
            authorization_id: id.to_owned(),
            status: match self.phase {
                Phase::Pending => "pending",
                Phase::Approved => "approved",
                Phase::Denied => "denied",
                Phase::Expired => "expired",
                Phase::Cancelled => "cancelled",
                Phase::Activated => "activated",
            },
            expires_at: self.expires_at,
            poll_after_ms: if self.phase == Phase::Pending {
                1000
            } else {
                0
            },
        }
    }

    fn require_approved(&self) -> Result<(), AccessError> {
        match self.phase {
            Phase::Approved => Ok(()),
            Phase::Expired => Err(error("authorization_expired")),
            Phase::Activated => Err(error("authorization_already_activated")),
            _ => Err(error("authorization_not_ready")),
        }
    }
}

#[derive(Default)]
struct Store {
    grants: BTreeMap<String, StoredGrant>,
    active_calls: BTreeMap<String, CancellationToken>,
    attempts: BTreeMap<String, Attempt>,
    cooldown: Option<Instant>,
}

impl Store {
    fn sweep(&mut self) {
        let now = Instant::now();
        for attempt in self.attempts.values_mut().filter(|attempt| attempt.live()) {
            if attempt.cancellation.is_cancelled() {
                attempt.finish(Phase::Cancelled, now);
            } else if now >= attempt.deadline {
                let terminal_at = attempt.deadline;
                attempt.finish(Phase::Expired, terminal_at);
                self.cooldown = Some(terminal_at + COOLDOWN);
            }
        }
        self.attempts.retain(|_, attempt| {
            attempt
                .finished
                .is_none_or(|at| now.duration_since(at) < RETENTION)
        });
        let mut terminals: Vec<_> = self
            .attempts
            .iter()
            .filter_map(|(id, attempt)| attempt.finished.map(|at| (at, id.clone())))
            .collect();
        terminals.sort_unstable();
        let excess = terminals.len().saturating_sub(MAX_TERMINAL);
        for (_, id) in terminals.into_iter().take(excess) {
            self.attempts.remove(&id);
        }
    }

    fn proven(&mut self, id: &str, verifier: &str) -> Result<&mut Attempt, AccessError> {
        if decode_proof(verifier).is_none() {
            return Err(error("invalid_request"));
        }
        self.attempts
            .get_mut(id)
            .filter(|attempt| constant_eq(&attempt.challenge, &digest(verifier)))
            .ok_or_else(|| error("not_found"))
    }
}

pub struct PluginAccess {
    path: Option<PathBuf>,
    unavailable: bool,
    state: Arc<Mutex<Store>>,
    events: broadcast::Sender<PluginEvent>,
}

impl Default for PluginAccess {
    fn default() -> Self {
        Self {
            path: None,
            unavailable: false,
            state: Arc::new(Mutex::new(Store::default())),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }
}

impl PluginAccess {
    pub fn new(path: PathBuf) -> anyhow::Result<Self> {
        let mut grants: BTreeMap<String, StoredGrant> = match fs::File::open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    file.set_permissions(fs::Permissions::from_mode(0o600))?;
                }
                serde_json::from_reader(file)?
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(err.into()),
        };
        anyhow::ensure!(
            grants.iter().all(|(id, value)| {
                id.starts_with("plugin:")
                    && id == &value.grant.id
                    && value.grant.revision > 0
                    && matches!(value.grant.status.as_str(), "active" | "paused" | "revoked")
            }),
            "invalid plugin grant store"
        );
        // Previously revoked grants have no usable credentials or permissions.
        // Keep them as name-only tombstones without touching the audit trail.
        let mut scrubbed = false;
        for stored in grants
            .values_mut()
            .filter(|stored| stored.grant.is_deleted())
        {
            scrubbed |= scrub_deleted_grant(stored);
        }
        if scrubbed {
            save(&path, &grants)?;
        }
        Ok(Self {
            path: Some(path),
            unavailable: false,
            state: Arc::new(Mutex::new(Store {
                grants,
                ..Store::default()
            })),
            events: broadcast::channel(EVENT_CAPACITY).0,
        })
    }

    pub(crate) fn unavailable() -> Self {
        Self {
            unavailable: true,
            ..Self::default()
        }
    }

    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<PluginEvent> {
        self.events.subscribe()
    }

    pub(crate) fn emit_catalog_changed(&self) {
        let _ = self.events.send(PluginEvent::CatalogChanged);
    }

    pub(crate) fn emit_write_status(&self, status: crate::write_operations::WriteStatus) {
        if status.token_id.starts_with("plugin:") {
            let _ = self.events.send(PluginEvent::WriteStatusChanged {
                grant_id: status.token_id.clone(),
                status,
            });
        }
    }

    pub(crate) fn is_available(&self) -> bool {
        !self.unavailable && !self.state.is_poisoned()
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, AccessError> {
        if self.unavailable {
            return Err(error("unavailable"));
        }
        let mut store = self.state.lock().map_err(|_| error("unavailable"))?;
        store.sweep();
        Ok(store)
    }

    fn persist(&self, grants: &BTreeMap<String, StoredGrant>) -> Result<(), AccessError> {
        if let Some(path) = &self.path {
            save(path, grants).map_err(|_| error("unavailable"))?;
        }
        Ok(())
    }

    pub fn authenticate(&self, bearer: &str) -> Result<PluginGrant, AccessError> {
        let digest = token_digest(bearer)?;
        let store = self.lock()?;
        let mut matched = None;
        let mut paused = false;
        for stored in store.grants.values() {
            if constant_eq(&stored.digest, &digest) && !stored.grant.is_deleted() {
                if stored.grant.is_active() {
                    matched = Some(&stored.grant);
                } else if stored.grant.status == "paused" && stored.grant.expires_at > Utc::now() {
                    paused = true;
                }
            }
        }
        if let Some(grant) = matched {
            Ok(grant.clone())
        } else if paused {
            Err(error("grant_paused"))
        } else {
            Err(error("invalid_credential"))
        }
    }

    pub fn authenticate_revocable(&self, bearer: &str) -> Result<PluginGrant, AccessError> {
        let digest = token_digest(bearer)?;
        let store = self.lock()?;
        let mut matched = None;
        for stored in store.grants.values() {
            if constant_eq(&stored.digest, &digest) && !stored.grant.is_deleted() {
                matched = Some(&stored.grant);
            }
        }
        matched.cloned().ok_or_else(|| error("invalid_credential"))
    }

    pub fn renew(&self, bearer: &str) -> Result<PluginGrant, AccessError> {
        let digest = token_digest(bearer)?;
        let mut store = self.lock()?;
        let mut target_id = None;
        for (id, stored) in &store.grants {
            if constant_eq(&stored.digest, &digest) && stored.grant.is_active() {
                target_id = Some(id.clone());
            }
        }
        let id = target_id.ok_or_else(|| error("invalid_credential"))?;
        let mut grants = store.grants.clone();
        let grant = &mut grants.get_mut(&id).ok_or_else(|| error("invalid_credential"))?.grant;
        grant.expires_at = Utc::now() + TimeDelta::days(90);
        let updated = grant.clone();
        self.persist(&grants)?;
        store.grants = grants;
        drop(store);
        let _ = self.events.send(PluginEvent::GrantUpdated {
            grant_id: updated.id.clone(),
            revision: updated.revision,
            status: updated.status.clone(),
            expires_at: updated.expires_at,
        });
        Ok(updated)
    }

    pub fn pause_if_active(&self, id: &str) -> Result<bool, AccessError> {
        let mut store = self.lock()?;
        let Some(existing) = store.grants.get(id) else {
            return Ok(false);
        };
        if !existing.grant.is_active() {
            return Ok(false);
        }
        let mut grants = store.grants.clone();
        let grant = &mut grants.get_mut(id).ok_or_else(|| error("not_found"))?.grant;
        grant.status = "paused".into();
        grant.revision = grant
            .revision
            .checked_add(1)
            .ok_or_else(|| error("unavailable"))?;
        let snapshot = grant.clone();
        self.persist(&grants)?;
        store.grants = grants;
        if let Some(cancellation) = store.active_calls.remove(id) {
            cancellation.cancel();
        }
        drop(store);
        let _ = self.events.send(PluginEvent::GrantUpdated {
            grant_id: snapshot.id,
            revision: snapshot.revision,
            status: snapshot.status,
            expires_at: snapshot.expires_at,
        });
        Ok(true)
    }

    pub(crate) fn call_cancellation(
        &self,
        grant: &PluginGrant,
    ) -> Result<CancellationToken, AccessError> {
        let mut store = self.lock()?;
        let current = store
            .grants
            .get(&grant.id)
            .ok_or_else(|| error("invalid_credential"))?;
        if !current.grant.is_active() || current.grant.revision != grant.revision {
            return Err(error("invalid_credential"));
        }
        Ok(store
            .active_calls
            .entry(grant.id.clone())
            .or_default()
            .clone())
    }

    pub fn get(&self, id: &str) -> Option<PluginGrant> {
        self.lock()
            .ok()?
            .grants
            .get(id)
            .map(|stored| stored.grant.clone())
    }

    pub fn list(&self) -> Result<Vec<PluginGrant>, AccessError> {
        let store = self.lock()?;
        let mut visible = store
            .grants
            .values()
            .filter(|stored| !stored.grant.is_deleted())
            .map(|stored| {
                let mut grant = stored.grant.clone();
                if grant.expires_at <= Utc::now() {
                    grant.status = "expired".into();
                }
                grant
            })
            .collect::<Vec<_>>();
        visible.extend(
            store
                .attempts
                .iter()
                .filter(|(_, attempt)| attempt.phase == Phase::Approved)
                .map(|(id, attempt)| PluginGrant {
                    id: format!("pending:{id}"),
                    agent_name: attempt.input.agent_name.clone(),
                    plugin_name: attempt.input.plugin_name.clone(),
                    plugin_version: attempt.input.plugin_version.clone(),
                    agent_version: attempt.input.agent_version.clone(),
                    expires_at: attempt.expires_at,
                    status: "awaiting_activation".into(),
                    denied_connections: Vec::new(),
                    denied_tools: Vec::new(),
                    logs_allowed: true,
                    write_grants: BTreeMap::new(),
                    revision: 0,
                }),
        );
        Ok(visible)
    }

    pub fn begin(
        &self,
        mut input: AuthorizationInput,
        cancellation: CancellationToken,
    ) -> Result<(AuthorizationReceipt, bool), AccessError> {
        normalize(&mut input.agent_name, 80)?;
        normalize(&mut input.plugin_name, 80)?;
        normalize(&mut input.plugin_version, 64)?;
        normalize(&mut input.plugin_id, 128)?;
        normalize(&mut input.client_request_id, 128)?;
        if let Some(version) = &mut input.agent_version {
            normalize(version, 64)?;
        }
        let challenge =
            decode_proof(&input.poll_challenge).ok_or_else(|| error("invalid_request"))?;
        let mut store = self.lock()?;
        if cancellation.is_cancelled() {
            return Err(error("unavailable"));
        }
        for (id, attempt) in &store.attempts {
            if attempt.input.client_request_id == input.client_request_id {
                if constant_eq(&attempt.challenge, &challenge) && attempt.input == input {
                    return Ok((attempt.receipt(id), false));
                }
                return Err(error("authorization_conflict"));
            }
        }
        if store.attempts.values().any(Attempt::live) {
            return Err(error("pending_limit"));
        }
        if store.cooldown.is_some_and(|until| Instant::now() < until) {
            return Err(error("rate_limited"));
        }
        let id = Uuid::new_v4().to_string();
        let attempt = Attempt {
            input,
            challenge,
            phase: Phase::Pending,
            deadline: Instant::now() + WINDOW,
            expires_at: Utc::now() + TimeDelta::seconds(60),
            finished: None,
            credential: None,
            cancellation: cancellation.clone(),
        };
        let receipt = attempt.receipt(&id);
        store.attempts.insert(id.clone(), attempt);
        self.watch(id, cancellation);
        Ok((receipt, true))
    }

    pub fn poll(&self, id: &str, verifier: &str) -> Result<AuthorizationReceipt, AccessError> {
        Ok(self.lock()?.proven(id, verifier)?.receipt(id))
    }

    pub fn exchange(&self, id: &str, verifier: &str) -> Result<CredentialReceipt, AccessError> {
        let mut store = self.lock()?;
        let attempt = store.proven(id, verifier)?;
        attempt.require_approved()?;
        Ok(attempt
            .credential
            .get_or_insert_with(|| {
                let access_token = format!(
                    "{}{}{}",
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple()
                );
                CredentialReceipt {
                    grant_id: format!("plugin:{}", Uuid::new_v4()),
                    access_token,
                    expires_at: Utc::now() + TimeDelta::days(90),
                }
            })
            .clone())
    }

    pub fn activate(&self, id: &str, bearer: &str) -> Result<PluginGrant, AccessError> {
        let presented_digest = token_digest(bearer)?;
        let mut store = self.lock()?;
        if let Some(stored) = store
            .grants
            .values()
            .find(|stored| stored.authorization_id == id)
        {
            return if constant_eq(&stored.digest, &presented_digest) && stored.grant.is_active() {
                Ok(stored.grant.clone())
            } else {
                Err(error("invalid_credential"))
            };
        }
        let attempt = store
            .attempts
            .get(id)
            .ok_or_else(|| error("invalid_credential"))?;
        let credential = attempt
            .credential
            .as_ref()
            .ok_or_else(|| error("invalid_credential"))?;
        if !constant_eq(&digest(&credential.access_token), &presented_digest) || !attempt.live() {
            return Err(error("invalid_credential"));
        }
        let grant = PluginGrant {
            id: credential.grant_id.clone(),
            agent_name: attempt.input.agent_name.clone(),
            plugin_name: attempt.input.plugin_name.clone(),
            plugin_version: attempt.input.plugin_version.clone(),
            agent_version: attempt.input.agent_version.clone(),
            expires_at: credential.expires_at,
            status: "active".into(),
            denied_connections: Vec::new(),
            denied_tools: Vec::new(),
            logs_allowed: true,
            write_grants: BTreeMap::new(),
            revision: 1,
        };
        let stored = StoredGrant {
            grant: grant.clone(),
            authorization_id: id.to_owned(),
            plugin_id: attempt.input.plugin_id.clone(),
            digest: presented_digest,
        };
        let mut grants = store.grants.clone();
        if grants.insert(grant.id.clone(), stored).is_some() {
            return Err(error("unavailable"));
        }
        if attempt.cancellation.is_cancelled() || Instant::now() >= attempt.deadline {
            return Err(error("invalid_credential"));
        }
        self.persist(&grants)?;
        store.grants = grants;
        if let Some(attempt) = store.attempts.get_mut(id) {
            attempt.finish(Phase::Activated, Instant::now());
        }
        Ok(grant)
    }

    pub fn pending(&self) -> Option<AuthorizationPrompt> {
        let store = self.lock().ok()?;
        let (id, attempt) = store
            .attempts
            .iter()
            .find(|(_, attempt)| attempt.phase == Phase::Pending)?;
        Some(AuthorizationPrompt {
            authorization_id: id.clone(),
            agent_name: attempt.input.agent_name.clone(),
            plugin_name: attempt.input.plugin_name.clone(),
            agent_version: attempt.input.agent_version.clone(),
            plugin_version: attempt.input.plugin_version.clone(),
            expires_at: attempt.expires_at,
        })
    }

    pub fn decide(&self, id: &str, allow: bool) -> Result<(), AccessError> {
        let mut store = self.lock()?;
        let attempt = store
            .attempts
            .get_mut(id)
            .ok_or_else(|| error("not_found"))?;
        if attempt.phase != Phase::Pending {
            return Err(if attempt.phase == Phase::Expired {
                error("authorization_expired")
            } else {
                error("authorization_not_ready")
            });
        }
        let now = Instant::now();
        if allow {
            attempt.phase = Phase::Approved;
            attempt.deadline = now + WINDOW;
            attempt.expires_at = Utc::now() + TimeDelta::seconds(60);
        } else {
            attempt.finish(Phase::Denied, now);
            store.cooldown = Some(now + COOLDOWN);
        }
        Ok(())
    }

    pub fn cancel(&self, id: &str) {
        if let Ok(mut store) = self.lock() {
            if let Some(attempt) = store.attempts.get_mut(id).filter(|attempt| attempt.live()) {
                attempt.finish(Phase::Cancelled, Instant::now());
            }
        }
    }

    pub fn update(&self, id: &str, action: GrantUpdate) -> Result<(), AccessError> {
        let mut store = self.lock()?;
        let mut grants = store.grants.clone();
        if let GrantUpdate::Rename { mut name } = action {
            normalize(&mut name, 80)?;
            let stored = grants.get_mut(id).ok_or_else(|| error("not_found"))?;
            if stored.grant.is_deleted() {
                return Err(error("not_found"));
            }
            if name != stored.grant.plugin_name {
                stored.grant.plugin_name = name;
                self.persist(&grants)?;
                store.grants = grants;
            }
            return Ok(());
        }
        let is_delete = matches!(action, GrantUpdate::Delete);
        let deleted_authorization = if is_delete {
            let deleted = grants.get_mut(id).ok_or_else(|| error("not_found"))?;
            if deleted.grant.is_deleted() {
                return Err(error("not_found"));
            }
            scrub_deleted_grant(deleted);
            Some(deleted.authorization_id.clone())
        } else {
            Self::apply_permissions(&mut grants, id, action)?;
            None
        };
        let updated_snapshot = (!is_delete)
            .then(|| grants.get(id).map(|stored| stored.grant.clone()))
            .flatten();
        self.persist(&grants)?;
        store.grants = grants;
        // A retry of the original onboarding must not report a deleted grant
        // as activated, issue a credential, or show another prompt.
        if let Some(attempt) = deleted_authorization.and_then(|id| store.attempts.get_mut(&id)) {
            attempt.finish(Phase::Cancelled, Instant::now());
        }
        if let Some(cancellation) = store.active_calls.remove(id) {
            cancellation.cancel();
        }
        drop(store);
        if is_delete {
            let _ = self.events.send(PluginEvent::GrantRevoked {
                grant_id: id.to_owned(),
            });
        } else if let Some(grant) = updated_snapshot {
            let _ = self.events.send(PluginEvent::GrantUpdated {
                grant_id: grant.id,
                revision: grant.revision,
                status: grant.status,
                expires_at: grant.expires_at,
            });
        }
        Ok(())
    }

    /// Removes every write grant bound to one connection after its target
    /// changed or the connection was deleted.
    pub fn clear_connection_write_grants(&self, connection_id: &str) -> Result<(), AccessError> {
        let mut store = self.lock()?;
        let mut grants = store.grants.clone();
        let mut touched = Vec::new();
        for stored in grants.values_mut() {
            if stored.grant.write_grants.remove(connection_id).is_some() {
                if !stored.grant.is_deleted() {
                    stored.grant.revision = stored.grant.revision.saturating_add(1);
                    touched.push(stored.grant.clone());
                }
            }
        }
        if touched.is_empty() && grants.len() == store.grants.len() {
            // Check if any deleted grant had a stale entry (defensive).
            let any_removed = store
                .grants
                .values()
                .any(|s| s.grant.write_grants.contains_key(connection_id));
            if !any_removed {
                return Ok(());
            }
        }
        self.persist(&grants)?;
        store.grants = grants;
        drop(store);
        for grant in touched {
            let _ = self.events.send(PluginEvent::GrantUpdated {
                grant_id: grant.id,
                revision: grant.revision,
                status: grant.status,
                expires_at: grant.expires_at,
            });
        }
        Ok(())
    }

    fn apply_permissions(
        grants: &mut BTreeMap<String, StoredGrant>,
        id: &str,
        action: GrantUpdate,
    ) -> Result<(), AccessError> {
        let grant = &mut grants.get_mut(id).ok_or_else(|| error("not_found"))?.grant;
        if let GrantUpdate::SetEnabled { enabled } = action {
            if grant.is_deleted() || grant.expires_at <= Utc::now() {
                return Err(error("permission_denied"));
            }
            grant.status = if enabled { "active" } else { "paused" }.into();
            grant.revision = grant
                .revision
                .checked_add(1)
                .ok_or_else(|| error("unavailable"))?;
            return Ok(());
        }
        if !grant.is_active() {
            return Err(error("permission_denied"));
        }
        match action {
            GrantUpdate::Delete | GrantUpdate::Rename { .. } | GrantUpdate::SetEnabled { .. } => {
                return Err(error("invalid_request"))
            }
            GrantUpdate::SetConnection {
                connection_id,
                allowed,
            } => set_member(&mut grant.denied_connections, connection_id, !allowed),
            GrantUpdate::SetTool { tool_name, allowed } => {
                if crate::config::is_write_tool(&tool_name) {
                    for name in crate::config::WRITE_TOOL_NAMES {
                        set_member(&mut grant.denied_tools, name.to_owned(), !allowed);
                    }
                } else {
                    set_member(&mut grant.denied_tools, tool_name, !allowed);
                }
            }
            GrantUpdate::SetLogs { allowed } => grant.logs_allowed = allowed,
            GrantUpdate::SetWrite {
                connection_id,
                operation,
                allowed,
            } => {
                if !matches!(operation.as_str(), "insert" | "update" | "delete") {
                    return Err(error("invalid_request"));
                }
                let operations = grant.write_grants.entry(connection_id.clone()).or_default();
                set_member(operations, operation, allowed);
                if operations.is_empty() {
                    grant.write_grants.remove(&connection_id);
                }
            }
        }
        grant.revision = grant
            .revision
            .checked_add(1)
            .ok_or_else(|| error("unavailable"))?;
        Ok(())
    }

    fn watch(&self, id: String, cancellation: CancellationToken) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let state = Arc::downgrade(&self.state);
        runtime.spawn(async move {
            loop {
                let deadline = {
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    let Ok(mut store) = state.lock() else {
                        return;
                    };
                    store.sweep();
                    let Some(attempt) = store.attempts.get(&id).filter(|attempt| attempt.live())
                    else {
                        return;
                    };
                    attempt.deadline
                };
                tokio::select! {
                    _ = cancellation.cancelled() => {},
                    _ = tokio::time::sleep_until(deadline.into()) => {},
                }
            }
        });
    }
}

fn normalize(value: &mut String, limit: usize) -> Result<(), AccessError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().take(limit + 1).count() > limit
        || trimmed.chars().any(|ch| ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err(error("invalid_request"));
    }
    *value = trimmed.to_owned();
    Ok(())
}

fn decode_proof(proof: &str) -> Option<[u8; 32]> {
    if proof.len() != 43 {
        return None;
    }
    let mut decoded = [0; 32];
    (URL_SAFE_NO_PAD.decode_slice(proof, &mut decoded).ok()? == 32).then_some(decoded)
}

fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn token_digest(bearer: &str) -> Result<[u8; 32], AccessError> {
    if bearer.len() != 96 || !bearer.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(error("invalid_credential"));
    }
    Ok(digest(bearer))
}

fn constant_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut difference = 0;
    for index in 0..32 {
        difference |= std::hint::black_box(left[index] ^ right[index]);
    }
    difference == 0
}

fn set_member(values: &mut Vec<String>, value: String, present: bool) {
    if present {
        if !values.contains(&value) {
            values.push(value);
        }
    } else {
        values.retain(|existing| existing != &value);
    }
}

/// Turns a grant into a tombstone: the identity stays for audit attribution,
/// while credentials and permissions are discarded. Returns whether it changed.
fn scrub_deleted_grant(stored: &mut StoredGrant) -> bool {
    let already_scrubbed = stored.grant.is_deleted()
        && stored.digest == [0; 32]
        && !stored.grant.logs_allowed
        && stored.grant.denied_connections.is_empty()
        && stored.grant.denied_tools.is_empty()
        && stored.grant.write_grants.is_empty();
    if already_scrubbed {
        return false;
    }
    stored.grant.status = "revoked".into();
    stored.grant.revision = stored.grant.revision.saturating_add(1);
    stored.grant.denied_connections.clear();
    stored.grant.denied_tools.clear();
    stored.grant.write_grants.clear();
    stored.grant.logs_allowed = false;
    stored.digest = [0; 32];
    true
}

fn save(path: &Path, grants: &BTreeMap<String, StoredGrant>) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(&mut file, grants)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}
