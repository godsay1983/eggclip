//! Native-service enrollment flow. Do not return this state or plaintext grants to a WebView.
use super::{
    bootstrap::{
        self, JoinGrant, JoinInvitation, JoinRequest, JoinResponse, JoinResult, MAX_JOIN_BYTES,
    },
    bootstrap_ledger::{self, JoinLedger},
    bootstrap_transport::{self, BootstrapTransport},
    client::{Condition, RelayError, S3Client},
    settings::error_code,
    signing::Credentials,
};
use crate::crypto::{encode_base64url, Ed25519Identity, X25519Secret};
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "enrollment_tests.rs"]
mod tests;

fn random<const N: usize>() -> JoinResult<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::getrandom(bytes.as_mut()).map_err(|_| "crypto")?;
    Ok(bytes)
}
fn object_key(i: &JoinInvitation, grant: &JoinGrant, leaf: &str) -> String {
    format!(
        "{}bootstrap/{}/{leaf}",
        grant.config.prefix, i.invitation_id
    )
}

pub struct OwnerEnrollment {
    invitation: JoinInvitation,
    ephemeral: X25519Secret,
    identity: Ed25519Identity,
    grant: JoinGrant,
    client: S3Client,
    generation: u32,
}
impl OwnerEnrollment {
    pub fn expires_at(&self) -> u64 {
        self.invitation.expires_at
    }
    pub fn start(
        grant: JoinGrant,
        space_id: String,
        owner_id: String,
        identity: Ed25519Identity,
        generation: u32,
        ledger: &impl JoinLedger,
        now: u64,
    ) -> JoinResult<Self> {
        grant.validate()?;
        let client = S3Client::new(
            grant.config.clone(),
            Credentials::new(grant.access_key.clone(), grant.secret_key.clone())
                .map_err(error_code)?,
        )
        .map_err(error_code)?
        .with_object_limit(MAX_JOIN_BYTES)
        .map_err(error_code)?;
        let ephemeral = X25519Secret::from_private_key(*random::<32>()?);
        let created_at = now / 1000 * 1000;
        let mut i = JoinInvitation {
            version: 1,
            invitation_id: uuid::Uuid::new_v4().to_string(),
            space_id,
            owner_id,
            owner_identity: encode_base64url(&identity.public_key()),
            owner_ephemeral: encode_base64url(&ephemeral.public_key()),
            created_at,
            expires_at: created_at.checked_add(300000).ok_or("invalid")?,
            secret: encode_base64url(random::<32>()?.as_ref()),
            request_url: String::new(),
            response_url: String::new(),
        };
        i.request_url = client
            .invitation_url_at(
                &object_key(&i, &grant, "request"),
                "PUT",
                300,
                (created_at / 1000) as i64,
            )
            .map_err(error_code)?;
        i.response_url = client
            .invitation_url_at(
                &object_key(&i, &grant, "response"),
                "GET",
                300,
                (created_at / 1000) as i64,
            )
            .map_err(error_code)?;
        i.validate(now)?;
        grant.validate_for(&i)?;
        bootstrap_ledger::register(ledger, &i, generation, now)?;
        Ok(Self {
            invitation: i,
            ephemeral,
            identity,
            grant,
            client,
            generation,
        })
    }
    pub fn invitation_string(&self, now: u64) -> JoinResult<String> {
        bootstrap_transport::invitation_string(&self.invitation, now)
    }
    pub async fn poll_request(&self, clock: impl Fn() -> u64) -> JoinResult<Option<JoinRequest>> {
        self.invitation.validate(clock())?;
        let result = self
            .client
            .get(
                &object_key(&self.invitation, &self.grant, "request"),
                Condition::None,
            )
            .await;
        self.invitation.validate(clock())?;
        let response = match result {
            Ok(v) => v,
            Err(RelayError::NotFound) => return Ok(None),
            Err(e) => return Err(error_code(e)),
        };
        let request: JoinRequest =
            bootstrap::parse(std::str::from_utf8(&response.body).map_err(|_| "invalid")?)?;
        bootstrap::verify_request(&self.invitation, &request, clock())?;
        Ok(Some(request))
    }
    pub fn confirmation(&self, request: &JoinRequest, now: u64) -> JoinResult<(String, String)> {
        Ok((
            bootstrap::confirmation_code(&self.invitation, request, now)?,
            bootstrap::request_binding(&self.invitation, request, now)?,
        ))
    }
    // Settings/member commit serialization belongs to the assembly layer. All network I/O is after approval.
    pub async fn approve_and_deliver(
        &self,
        request: &JoinRequest,
        confirmed_binding: &str,
        current_generation: u32,
        ledger: &impl JoinLedger,
        clock: impl Fn() -> u64,
    ) -> JoinResult<()> {
        let response = self.prepare_delivery(
            request,
            confirmed_binding,
            current_generation,
            ledger,
            &clock,
        )?;
        self.deliver(&response, clock).await
    }
    pub fn prepare_delivery(
        &self,
        request: &JoinRequest,
        confirmed_binding: &str,
        current_generation: u32,
        ledger: &impl JoinLedger,
        clock: impl Fn() -> u64,
    ) -> JoinResult<JoinResponse> {
        if current_generation != self.generation {
            return Err("stale");
        }
        bootstrap_ledger::approve(
            ledger,
            &self.invitation,
            request,
            confirmed_binding,
            current_generation,
            &clock,
            || {
                bootstrap::seal_grant(
                    &self.invitation,
                    request,
                    &self.ephemeral,
                    &self.identity,
                    &self.grant,
                    *random::<12>()?,
                    clock(),
                )
            },
        )
    }
    /// App path: approval consumption and locally trusted identity become durable together, before upload.
    pub(super) fn prepare_delivery_with_member(
        &self,
        request: &JoinRequest,
        confirmed_binding: &str,
        current_generation: u32,
        db: &mut rusqlite::Connection,
        clock: impl Fn() -> u64,
    ) -> JoinResult<JoinResponse> {
        let tx = db.transaction().map_err(|_| "storage")?;
        let response =
            self.prepare_delivery(request, confirmed_binding, current_generation, &*tx, &clock)?;
        let scope = super::transfer_context::TransferScope {
            config: self.grant.config.clone(),
            space_id: self.invitation.space_id.clone(),
            key_version: self.grant.key_version,
            device_id: self.invitation.owner_id.clone(),
            identity: self.invitation.owner_identity.clone(),
        };
        super::transfer_context::remember_approved(
            &tx,
            &scope,
            super::transfer_context::TrustedPeer {
                device_id: request.client_id.clone(),
                identity: request.client_identity.clone(),
            },
        )?;
        self.invitation.validate(clock())?;
        tx.commit().map_err(|_| "storage")?;
        Ok(response)
    }
    pub async fn deliver(
        &self,
        response: &JoinResponse,
        clock: impl Fn() -> u64,
    ) -> JoinResult<()> {
        self.invitation.validate(clock())?;
        let wire = serde_json::to_vec(&response).map_err(|_| "invalid")?;
        // Same persisted bytes on ambiguous upload retry; no new nonce and no second authorization.
        self.client
            .put(
                &object_key(&self.invitation, &self.grant, "response"),
                wire,
                Condition::None,
            )
            .await
            .map_err(error_code)?;
        self.invitation.validate(clock())?;
        Ok(())
    }
    pub fn cancel_local(&self, ledger: &impl JoinLedger) -> JoinResult<()> {
        bootstrap_ledger::cancel(ledger, &self.invitation.invitation_id)
    }
    pub async fn cancel(&self, ledger: &impl JoinLedger) -> JoinResult<()> {
        bootstrap_ledger::cancel(ledger, &self.invitation.invitation_id)?;
        self.cleanup().await
    }
    pub async fn cleanup(&self) -> JoinResult<()> {
        let mut failed = false;
        for leaf in ["request", "response"] {
            match self
                .client
                .delete(&object_key(&self.invitation, &self.grant, leaf))
                .await
            {
                Ok(_) | Err(RelayError::NotFound) => {}
                Err(_) => failed = true,
            }
        }
        if failed {
            Err("cleanup")
        } else {
            Ok(())
        }
    }
}

pub struct JoiningEnrollment {
    invitation: JoinInvitation,
    request: JoinRequest,
    ephemeral: X25519Secret,
    transport: BootstrapTransport,
    import_ticket: Option<super::joined::ImportTicket>,
}
impl JoiningEnrollment {
    pub fn expires_at(&self) -> u64 {
        self.invitation.expires_at
    }
    pub fn import_received(
        &self,
        metadata: &impl crate::storage::relay_settings::RelayMetadata,
        vault: &mut impl crate::secret_store::SecretBytesStore,
        grant: &JoinGrant,
        clock: impl Fn() -> u64,
    ) -> JoinResult<super::joined::ImportOutcome> {
        super::joined::import_grant(
            metadata,
            vault,
            self.import_ticket.as_ref().ok_or("invalid")?,
            &self.invitation,
            &self.request,
            grant,
            clock,
        )
    }
    pub fn from_string(
        value: &str,
        device_id: String,
        identity: &Ed25519Identity,
        now: u64,
    ) -> JoinResult<Self> {
        let invitation = bootstrap_transport::parse_invitation_string(value, now)?;
        let ephemeral = X25519Secret::from_private_key(*random::<32>()?);
        let request = bootstrap::sign_request(
            &invitation,
            JoinRequest {
                version: 1,
                invitation_id: invitation.invitation_id.clone(),
                client_id: device_id,
                client_identity: encode_base64url(&identity.public_key()),
                client_ephemeral: encode_base64url(&ephemeral.public_key()),
                nonce: encode_base64url(random::<32>()?.as_ref()),
                signature: String::new(),
                proof: String::new(),
            },
            identity,
            now,
        )?;
        Ok(Self {
            invitation,
            request,
            ephemeral,
            transport: BootstrapTransport::new()?,
            import_ticket: None,
        })
    }
    pub fn from_string_for_import(
        value: &str,
        device_id: String,
        identity: &Ed25519Identity,
        metadata: &impl crate::storage::relay_settings::RelayMetadata,
        now: u64,
    ) -> JoinResult<Self> {
        let ticket = super::joined::ImportTicket::capture(metadata)?;
        let mut session = Self::from_string(value, device_id, identity, now)?;
        session.import_ticket = Some(ticket);
        Ok(session)
    }
    pub async fn poll_and_import(
        &self,
        metadata: &impl crate::storage::relay_settings::RelayMetadata,
        vault: &mut impl crate::secret_store::SecretBytesStore,
        clock: impl Fn() -> u64,
    ) -> JoinResult<Option<super::joined::ImportOutcome>> {
        let ticket = self.import_ticket.as_ref().ok_or("invalid")?;
        let Some(grant) = self.poll_grant(&clock).await? else {
            return Ok(None);
        };
        super::joined::import_grant(
            metadata,
            vault,
            ticket,
            &self.invitation,
            &self.request,
            &grant,
            clock,
        )
        .map(Some)
    }
    pub fn confirmation_code(&self, now: u64) -> JoinResult<String> {
        bootstrap::confirmation_code(&self.invitation, &self.request, now)
    }
    pub async fn submit(&self, clock: impl Fn() -> u64) -> JoinResult<()> {
        self.transport
            .submit(&self.invitation, &self.request, clock)
            .await
    }
    // Only the native importer may receive this grant; import must atomically consume invitationId.
    pub async fn poll_grant(&self, clock: impl Fn() -> u64) -> JoinResult<Option<JoinGrant>> {
        let response: Option<JoinResponse> = self
            .transport
            .receive(&self.invitation, &self.request, &clock)
            .await?;
        response
            .map(|r| {
                bootstrap::open_grant(
                    &self.invitation,
                    &self.request,
                    &r,
                    &self.ephemeral,
                    clock(),
                )
            })
            .transpose()
    }
}
