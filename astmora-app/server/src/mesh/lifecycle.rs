use super::*;

const ANONYMOUS_MODE_DISABLED_MSG: &str =
    "已关闭免账号匿名模式，请先登录或注册 Astmora 账号后再使用";

enum StartupAttemptOutcome {
    Done,
    Retry { err: String },
}

enum BootNodeError {
    UnboundOnHub,
    Other(String),
}

pub(super) fn extract_handle_from_account_group_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    for (open, close) in [("（@", '）'), ("(@", ')')] {
        if let Some(start) = trimmed.find(open) {
            let rest = &trimmed[start + open.len()..];
            if let Some(end) = rest.find(close) {
                let candidate = rest[..end].trim();
                if !candidate.is_empty() && !candidate.starts_with("anon_") {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}


impl MeshManager {
    pub(super) async fn shutdown_ephemeral_and_loopback_forwards(&self) {
        let mut proxies = Vec::new();
        {
            let mut guard = self.ephemeral_fwds.lock().await;
            for (_, entry) in guard.drain() {
                proxies.push(entry.proxy);
            }
        }
        {
            let mut guard = self.loopback_fwds.lock().await;
            for (_, entry) in guard.drain() {
                proxies.push(entry.proxy);
            }
        }
        for proxy in proxies {
            let _ = tokio::time::timeout(Duration::from_secs(2), proxy.shutdown()).await;
        }
    }


    pub(super) fn build_status_view(
        guard: &MeshInner,
        tun: TunStatusSnapshot,
        hubnet: astmora_mesh::HubNetConfig,
        hubnet_allow_inbound: bool,
    ) -> MeshStatusView {
        let active_tunnels = guard
            .tunnels
            .iter()
            .map(|(node_id, t)| ActiveTunnelView {
                node_id: node_id.clone(),
                local_url: t.local_url.clone(),
                ws_url: t.ws_url.clone(),
                opened_at: t.opened_at.clone(),
            })
            .collect();
        let has_bound_account = !guard.persisted.anonymous
            && (guard.persisted.session_token.is_some()
                || guard
                    .persisted
                    .account_handle
                    .as_deref()
                    .is_some_and(|h| !h.trim().is_empty()));
        let auth_mode = if has_bound_account {
            "account"
        } else {
            "none"
        }
        .to_owned();
        MeshStatusView {
            node_id: guard.identity.node_id_str(),
            device_name: guard.identity.name.clone(),
            hub_url: guard.persisted.hub_url.clone(),
            account_id: guard.persisted.account_id.clone(),
            account_handle: guard.persisted.account_handle.clone(),
            account_email: guard.persisted.account_email.clone(),
            account_display_name: guard.persisted.account_display_name.clone(),
            account_avatar_url: guard.persisted.account_avatar_url.clone(),
            auth_mode,
            status: guard.status.clone(),
            relay_url: guard.relay_url.clone(),
            mesh_ip: guard.mesh_ip.clone(),
            mesh_domain: guard.mesh_domain.clone(),
            hubnet,
            hubnet_allow_inbound,
            web_remote_url: (!guard.persisted.hub_url.trim().is_empty()).then(|| {
                format!(
                    "{}/remote",
                    guard.persisted.hub_url.trim().trim_end_matches('/')
                )
            }),
            tun,
            last_error: guard.last_error.clone(),
            active_tunnels,
        }
    }

    pub async fn has_bound_account(&self) -> bool {
        let guard = self.inner.lock().await;
        !guard.persisted.anonymous
            && (guard.persisted.session_token.is_some()
                || guard
                    .persisted
                    .account_handle
                    .as_deref()
                    .is_some_and(|h| !h.trim().is_empty())
                || guard
                    .persisted
                    .account_id
                    .as_deref()
                    .is_some_and(|id| !id.trim().is_empty()))
    }

    pub(super) fn save_persisted(&self, persisted: &MeshPersistedState) {
        let _ = self.store.save_internal_json(
            INTERNAL_MESH_STATE_KEY,
            "Persisted Astmora Mesh Hub binding state",
            persisted,
        );
    }

    pub async fn start_if_configured(&self) {
        self.start_if_configured_with_backoff(
            Duration::from_secs(2),
            Duration::from_secs(30),
        )
        .await;
    }

    pub(super) async fn start_if_configured_with_backoff(
        &self,
        initial_backoff: Duration,
        max_backoff: Duration,
    ) {
        if std::env::var("ASTMORA_MESH_DISABLE").as_deref() == Ok("1") {
            return;
        }
        // Start the built-in unified DNS server immediately if enabled so local domestic DNS
        // and `*.astmora` resolution do not wait for Hub connection on boot.
        self.network.ensure_dns_server().await;
        let mut backoff = initial_backoff;
        let mut attempt: u32 = 0;
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        loop {
            if *shutdown_rx.borrow() {
                return;
            }
            attempt = attempt.saturating_add(1);
            match self.try_start_configured_once(attempt).await {
                StartupAttemptOutcome::Done => return,
                StartupAttemptOutcome::Retry { err } => {
                    self.boot_reconnect_attempts.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(
                        attempt,
                        retry_in_ms = backoff.as_millis() as u64,
                        %err,
                        "astmora-mesh startup connect failed; scheduling automatic retry"
                    );
                }
            }
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        return;
                    }
                }
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = backoff.saturating_mul(2).min(max_backoff);
        }
    }

    async fn try_start_configured_once(&self, attempt: u32) -> StartupAttemptOutcome {
        let _lifecycle = self.lifecycle_lock.lock().await;
        if *self.shutdown_tx.borrow() || self.node.read().await.is_some() {
            return StartupAttemptOutcome::Done;
        }
        enum BootAction {
            Account {
                hub_url: String,
                token: Option<String>,
                access_key: Option<String>,
                identity: DeviceKeypair,
                caps: DeviceCapabilitiesDto,
            },
            MigrateLegacyAnonymous {
                hub_url: String,
                access_key: Option<String>,
                identity: DeviceKeypair,
                caps: DeviceCapabilitiesDto,
            },
        }

        let action = {
            let mut guard = self.inner.lock().await;
            if guard.persisted.user_disabled || !guard.persisted.enabled {
                return StartupAttemptOutcome::Done;
            }
            let has_account_creds = guard.persisted.session_token.is_some()
                || guard
                    .persisted
                    .account_handle
                    .as_deref()
                    .is_some_and(|h| !h.trim().is_empty());
            if !guard.persisted.anonymous && has_account_creds {
                guard.status = "connecting".to_owned();
                BootAction::Account {
                    hub_url: guard.persisted.hub_url.clone(),
                    token: guard.persisted.session_token.clone(),
                    access_key: guard.persisted.access_key.clone(),
                    identity: guard.identity.clone(),
                    caps: guard.capabilities.clone(),
                }
            } else if guard.persisted.anonymous {
                // Legacy persisted state from versions that allowed anonymous enrollment:
                // probe Hub once to self-heal devices that are actually bound to a password
                // account, and cleanly disable truly anonymous devices back to standalone mode.
                guard.status = "connecting".to_owned();
                BootAction::MigrateLegacyAnonymous {
                    hub_url: guard.persisted.hub_url.clone(),
                    access_key: guard.persisted.access_key.clone(),
                    identity: guard.identity.clone(),
                    caps: guard.capabilities.clone(),
                }
            } else {
                return StartupAttemptOutcome::Done;
            }
        };

        match action {
            BootAction::Account {
                hub_url,
                token,
                access_key,
                identity,
                caps,
            } => {
                let parsed_hub = match validate_mesh_hub_url(&hub_url) {
                    Ok(u) => u,
                    Err(err) => {
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(format!("invalid hub url: {err}"));
                        return StartupAttemptOutcome::Done;
                    }
                };
                match self
                    .boot_node_inner(parsed_hub, token, access_key, identity, caps, true, false)
                    .await
                {
                    Ok(view) => {
                        tracing::info!(
                            attempt,
                            node_id = %view.node_id,
                            hub = %view.hub_url,
                            account_handle = ?view.account_handle,
                            relay = ?view.relay_url,
                            "astmora-mesh account node online"
                        );
                        StartupAttemptOutcome::Done
                    }
                    Err(BootNodeError::UnboundOnHub) => {
                        let mut guard = self.inner.lock().await;
                        guard.persisted.session_token = None;
                        guard.persisted.account_id = None;
                        guard.persisted.account_handle = None;
                        guard.persisted.anonymous = false;
                        guard.persisted.enabled = false;
                        guard.status = "disabled".to_owned();
                        guard.last_error =
                            Some("当前设备账号已解绑，请重新登录账号以开启组网".to_owned());
                        self.save_persisted(&guard.persisted);
                        StartupAttemptOutcome::Done
                    }
                    Err(BootNodeError::Other(err)) => {
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(err.clone());
                        StartupAttemptOutcome::Retry { err }
                    }
                }
            }
            BootAction::MigrateLegacyAnonymous {
                hub_url,
                access_key,
                identity,
                caps,
            } => {
                let parsed_hub = match validate_mesh_hub_url(&hub_url) {
                    Ok(u) => u,
                    Err(_) => {
                        let mut guard = self.inner.lock().await;
                        guard.persisted.anonymous = false;
                        guard.persisted.enabled = false;
                        guard.persisted.account_id = None;
                        guard.persisted.account_handle = None;
                        guard.persisted.session_token = None;
                        guard.status = "disabled".to_owned();
                        guard.last_error = None;
                        self.save_persisted(&guard.persisted);
                        return StartupAttemptOutcome::Done;
                    }
                };
                match self
                    .boot_node_inner(parsed_hub, None, access_key, identity, caps, true, true)
                    .await
                {
                    Ok(view) => {
                        tracing::info!(
                            attempt,
                            node_id = %view.node_id,
                            hub = %view.hub_url,
                            account_handle = ?view.account_handle,
                            "astmora-mesh self-healed legacy anonymous state back to bound account"
                        );
                        StartupAttemptOutcome::Done
                    }
                    Err(BootNodeError::UnboundOnHub) => {
                        tracing::info!(
                            attempt,
                            "clearing legacy anonymous mesh state; standalone mode until account login"
                        );
                        let mut guard = self.inner.lock().await;
                        guard.persisted.anonymous = false;
                        guard.persisted.enabled = false;
                        guard.persisted.account_id = None;
                        guard.persisted.account_handle = None;
                        guard.persisted.session_token = None;
                        guard.status = "disabled".to_owned();
                        guard.last_error = None;
                        self.save_persisted(&guard.persisted);
                        StartupAttemptOutcome::Done
                    }
                    Err(BootNodeError::Other(err)) => {
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(err.clone());
                        StartupAttemptOutcome::Retry { err }
                    }
                }
            }
        }
    }

    async fn resolve_bound_password_handle(
        hub_client: &HubClient,
        dev: &astmora_mesh::proto::DeviceView,
        existing_account_id: Option<&str>,
        existing_account_handle: Option<&str>,
        is_legacy_migration: bool,
    ) -> Result<Option<String>, BootNodeError> {
        match dev.account_auth_kind.as_deref() {
            Some("password" | "account" | "email" | "oauth") => {
                if let Some(h) = dev
                    .account_handle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(Some(h.to_owned()));
                }
                if let Some(h) = existing_account_handle
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(Some(h.to_owned()));
                }
            }
            Some(_) => {
                // Explicitly a non-password (anonymous `device_key`) account on Hub.
                return Err(BootNodeError::UnboundOnHub);
            }
            None => {
                // Older Hub that doesn't return `account_auth_kind` in `DeviceView` yet.
                if !is_legacy_migration {
                    let same_account = existing_account_id
                        .is_none_or(|id| id == dev.account_id.as_str());
                    if same_account {
                        if let Some(h) = existing_account_handle
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            return Ok(Some(h.to_owned()));
                        }
                    }
                }
            }
        }

        // Fallback against older Hubs: inspect `list_mesh_groups()` for the device's own
        // password-account default group (`is_account_default == true && owner_account_id == dev.account_id`).
        let groups = hub_client
            .list_mesh_groups()
            .await
            .map_err(|e| BootNodeError::Other(format!("query mesh groups during account check failed: {e}")))?
            .groups;
        if let Some(own_group) = groups
            .iter()
            .find(|g| g.is_account_default && g.owner_account_id == dev.account_id)
        {
            if let Some(h) = extract_handle_from_account_group_name(&own_group.name) {
                return Ok(Some(h));
            }
            if let Some(h) = existing_account_handle
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(h.to_owned()));
            }
        }

        Err(BootNodeError::UnboundOnHub)
    }

    async fn boot_node_inner(
        &self,
        hub_url: Url,
        session_token: Option<String>,
        access_key: Option<String>,
        mut identity: DeviceKeypair,
        mut capabilities: DeviceCapabilitiesDto,
        allow_device_key_reconnect: bool,
        is_legacy_migration: bool,
    ) -> Result<MeshStatusView, BootNodeError> {
        capabilities
            .extra
            .insert("control_v1".to_owned(), json!(true));
        #[cfg(feature = "desktop-control")]
        capabilities
            .extra
            .insert("webrtc_v1".to_owned(), json!(true));
        self.network.apply_capabilities(&mut capabilities);
        let hub_client = HubClient::new(hub_url.clone(), identity.secret_key.clone())
            .map_err(|e| BootNodeError::Other(format!("create hub client: {e}")))?;
        let reg_req = RegisterDeviceRequest {
            name: identity.name.clone(),
            legacy_device_id: identity.legacy_device_id.clone(),
            machine_id: astmora_mesh::compute_machine_id(&self.home),
            os: astmora_control::host_platform().to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            capabilities: capabilities.clone(),
        };

        let (prev_account_id, prev_account_handle, pending_name_sync) = {
            let guard = self.inner.lock().await;
            (
                guard.persisted.account_id.clone(),
                guard.persisted.account_handle.clone(),
                guard.persisted.pending_name_sync,
            )
        };

        let (dev, effective_session_token, resolved_handle) = if let Some(tok) = session_token {
            hub_client.set_session_token(Some(tok.clone()));
            match hub_client.register_device(&reg_req).await {
                Ok(dev) => {
                    let handle = dev
                        .account_handle
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or(prev_account_handle);
                    (dev, Some(tok), handle)
                }
                Err(err) if allow_device_key_reconnect && err.is_unauthorized() => {
                    // Login session token expired (e.g. >30 days); fall back to Ed25519
                    // device-signed reconnect while strictly verifying the device is still
                    // bound to a password account on the Hub.
                    tracing::info!(
                        "hub session token expired on reconnect; refreshing bound device via Ed25519 signature"
                    );
                    hub_client.set_session_token(None);
                    hub_client.set_access_key(access_key.clone());
                    let dev = hub_client
                        .enroll_device(&reg_req)
                        .await
                        .map_err(|e| {
                            BootNodeError::Other(format!(
                                "reconnect bound device with hub failed: {e}"
                            ))
                        })?;
                    let handle = Self::resolve_bound_password_handle(
                        &hub_client,
                        &dev,
                        prev_account_id.as_deref(),
                        prev_account_handle.as_deref(),
                        false,
                    )
                    .await?;
                    (dev, None, handle)
                }
                Err(err) => {
                    return Err(BootNodeError::Other(format!(
                        "register device with hub failed: {err}"
                    )));
                }
            }
        } else {
            if !allow_device_key_reconnect {
                return Err(BootNodeError::Other(ANONYMOUS_MODE_DISABLED_MSG.to_owned()));
            }
            hub_client.set_access_key(access_key.clone());
            let dev = hub_client.enroll_device(&reg_req).await.map_err(|e| {
                BootNodeError::Other(format!("reconnect bound device with hub failed: {e}"))
            })?;
            let handle = Self::resolve_bound_password_handle(
                &hub_client,
                &dev,
                prev_account_id.as_deref(),
                prev_account_handle.as_deref(),
                is_legacy_migration,
            )
            .await?;
            (dev, None, handle)
        };

        let mut synced_name_to_hub = false;
        if pending_name_sync && dev.name.trim() != identity.name.trim() {
            let patch = PatchDeviceRequest {
                name: Some(identity.name.clone()),
                capabilities: None,
            };
            match hub_client.patch_device(&dev.node_id, &patch).await {
                Ok(_) => {
                    synced_name_to_hub = true;
                }
                Err(err) => {
                    tracing::warn!(%err, "failed to sync pending local device name to Hub on boot");
                }
            }
        } else if !pending_name_sync
            && !dev.name.trim().is_empty()
            && dev.name.trim() != identity.name.trim()
        {
            identity.name = dev.name.trim().chars().take(64).collect();
            let _ = astmora_mesh::identity::save_device_keypair(
                &astmora_mesh::identity::device_key_path(&self.home),
                &identity,
            );
        }

        {
            let mut guard = self.inner.lock().await;
            guard.identity.name = identity.name.clone();
            guard.persisted.account_id = Some(dev.account_id);
            if let Some(handle) = resolved_handle {
                guard.persisted.account_handle = Some(handle);
            }
            guard.persisted.session_token = effective_session_token.clone();
            guard.persisted.anonymous = false;
            guard.persisted.enabled = true;
            if pending_name_sync && (synced_name_to_hub || dev.name.trim() == identity.name.trim()) {
                guard.persisted.pending_name_sync = false;
            }
            guard.mesh_ip = dev.mesh_ip;
            self.save_persisted(&guard.persisted);
        }

        let xfer_dir = self.home.join("mesh-xfer");
        let mut cfg = MeshNodeConfig::new(hub_url, identity, xfer_dir);
        if let Ok(raw_relay) = std::env::var("ASTMORA_RELAY_URL") {
            let trimmed = raw_relay.trim();
            if !trimmed.is_empty() {
                if let Ok(parsed) = Url::parse(trimmed) {
                    cfg.relay_url = Some(parsed);
                }
            }
        }
        cfg.capabilities = capabilities;
        cfg.max_xfer_bytes = DEFAULT_MAX_XFER_BYTES;

        let node = MeshNode::start_with_session(cfg, effective_session_token)
            .await
            .map_err(|e| BootNodeError::Other(format!("start mesh endpoint failed: {e}")))?;
        node.hub_client().set_access_key(access_key);
        self.standalone_control
            .set_hub_signing_key(node.hub_signing_key());
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        node.set_control_handler(Some(native_control_handler(
            Arc::clone(&self.control_consent),
            Arc::clone(&self.peer_cache),
            Arc::clone(&self.standalone_control),
        )));
        node.set_forward_handler(Some(self.network.forward_handler()));
        node.set_group_voice_handler(
            self.group_voice_handler
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        );

        // Auto-join any startup fixed Mesh group invite code(s) from ASTMORA_JOIN_CODES / ASTMORA_JOIN_CODE.
        for code in parse_env_startup_join_codes() {
            match node.hub_client().join_mesh_group(&code).await {
                Ok(group) => {
                    tracing::info!(
                        group_id = %group.id,
                        group_name = %group.name,
                        "astmora-server auto-joined Mesh group via startup fixed invite code"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        code = %code,
                        %err,
                        "astmora-server startup fixed invite code join failed"
                    );
                }
            }
        }

        let _ = node.sync_authorizations().await;
        // Prime permanent invite policy version right after boot so revoked/older permanent
        // tickets are rejected immediately even before the user opens `/remote-control`.
        {
            let hub_for_prime = node.hub_client().clone();
            let standalone = Arc::clone(&self.standalone_control);
            tokio::spawn(async move {
                if let Ok(invites) = hub_for_prime.get_control_invites().await {
                    if let Some(perm) = invites.permanent {
                        let _ = standalone.sync_permanent_policy(perm.version, perm.enabled);
                    }
                }
            });
        }

        let relay_url = node.relay_url().to_string();
        // Fresh Mesh boot clears any transient boot-time exit suppression from an earlier run.
        self.exit_suppressed.store(false, Ordering::Relaxed);
        let should_auto_start_tun = {
            let guard = self.inner.lock().await;
            guard.persisted.tun_enabled || self.network.tun_exit_enabled()
        };

        self.stop_tun_internal().await;

        let prev_tunnels = {
            let mut guard = self.inner.lock().await;
            let prev_tunnels: Vec<OpenTunnelEntry> =
                guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "ready".to_owned();
            guard.relay_url = Some(relay_url);
            guard.last_error = None;
            prev_tunnels
        };

        let node_arc = Arc::new(node);
        self.network.set_dns_node(Some(Arc::clone(&node_arc)));
        let prev_node = self.node.write().await.replace(node_arc);

        // Tear down replaced tunnels and previous iroh endpoint asynchronously so account
        // register/login/connect HTTP requests return immediately once the new node is ready
        // instead of blocking up to 60s waiting for old QUIC connections to drain.
        if !prev_tunnels.is_empty() || prev_node.is_some() {
            tokio::spawn(async move {
                for entry in prev_tunnels {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(3),
                        entry.tunnel.shutdown(),
                    )
                    .await;
                }
                if let Some(old) = prev_node {
                    let _ = tokio::time::timeout(Duration::from_secs(5), async move {
                        match Arc::try_unwrap(old) {
                            Ok(owned) => owned.shutdown().await,
                            Err(shared) => shared.raw_endpoint().close().await,
                        }
                    })
                    .await;
                }
            });
        }

        // Bring persisted Exit Proxy, Jump Rules, and optional TUN online automatically after Mesh connects.
        {
            let this = self.clone();
            tokio::spawn(async move {
                // Mesh-only TUN can re-attach immediately before WAN Hub roundtrips for near-zero
                // restart gap. Transparent exit TUN MUST wait for `list_nodes()` + `network_status()`
                // first so `effective_exit` and peer underlay bypass IPs are populated before
                // `table 200` captures host traffic (preventing startup black-holing or hostname-Hub
                // DNS deadlocks).
                let mut tun_started_early = false;
                let want_tun_exit = this.network.tun_exit_enabled();
                if should_auto_start_tun
                    && !want_tun_exit
                    && this.inner.lock().await.mesh_ip.is_some()
                {
                    if this.start_tun_internal().await.is_ok() {
                        tun_started_early = true;
                    }
                }
                let _ = this.sync_hubnet_from_hub().await;
                let _ = this.list_nodes().await;
                let _ = this.network_status().await;
                if should_auto_start_tun && !tun_started_early {
                    if let Err(err) = this.start_tun_internal().await {
                        tracing::warn!(%err, "persisted Mesh TUN failed to auto-start on boot");
                        if this.network.tun_exit_enabled() {
                            // Fall back to Mesh-only TUN if transparent exit policy routing failed on boot.
                            // Keep the persisted intent (never write `tun_exit_enabled = false` here) so a
                            // capability lost during a binary upgrade cannot silently disable the feature —
                            // re-applying `sudo setcap cap_net_admin+ep` and restarting brings it straight back.
                            this.exit_suppressed.store(true, Ordering::Relaxed);
                            if this.inner.lock().await.persisted.tun_enabled {
                                let _ = this.start_tun_internal().await;
                            }
                        }
                    }
                }
            });
        }

        // iroh can rebind its UDP sockets (network change, path migration). The sport exemption
        // rules of the transparent-exit policy are a snapshot: until they are refreshed the
        // Mesh's own QUIC traffic is captured into `astmora0` and the underlay collapses.
        // Reconcile runs every 30 s; this watcher closes the gap to ~5 s.
        // Cancel any previous watcher before spawning so repeated boots never leak tasks.
        #[cfg(target_os = "linux")]
        {
            self.stop_udp_watcher().await;
            let (stop_tx, mut stop_rx) = watch::channel(false);
            *self.udp_watcher_stop.lock().await = Some(stop_tx);
            let this = self.clone();
            tokio::spawn(async move {
                let mut last: Option<Vec<u16>> = None;
                let mut ticker = tokio::time::interval(Duration::from_secs(5));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        biased;
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() {
                                break;
                            }
                        }
                        _ = ticker.tick() => {}
                    }
                    let Some(node) = this.active_node().await else {
                        last = None;
                        continue;
                    };
                    let mut ports: Vec<u16> = node
                        .raw_endpoint()
                        .bound_sockets()
                        .iter()
                        .map(|addr| addr.port())
                        .filter(|port| *port != 0)
                        .collect();
                    ports.sort_unstable();
                    ports.dedup();
                    if last.as_ref() == Some(&ports) {
                        continue;
                    }
                    let had_previous = last.is_some();
                    last = Some(ports);
                    if had_previous {
                        this.refresh_exit_routing_rules().await;
                    }
                }
            });
        }

        Ok(self.status_view().await)
    }

    pub async fn connect_anonymous(
        &self,
        _hub_url: Option<String>,
        _device_name: Option<String>,
        _access_key: Option<String>,
    ) -> Result<MeshStatusView, String> {
        Err(ANONYMOUS_MODE_DISABLED_MSG.to_owned())
    }

    async fn prepare_hub_auth_target(
        &self,
        hub_url: Option<String>,
        device_name: Option<String>,
    ) -> Result<(String, Url, Option<String>, DeviceKeypair, DeviceCapabilitiesDto), String> {
        let (clean_hub, preserved_key, identity, caps) = {
            let mut guard = self.inner.lock().await;
            if let Some(name) = device_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                guard.identity.name = name.chars().take(64).collect();
                guard.persisted.pending_name_sync = true;
                let _ = astmora_mesh::identity::save_device_keypair(
                    &astmora_mesh::identity::device_key_path(&self.home),
                    &guard.identity,
                );
                self.save_persisted(&guard.persisted);
            }
            let hub = hub_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_owned())
                .unwrap_or_else(|| {
                    if guard.persisted.hub_url.trim().is_empty() {
                        resolve_default_hub_url()
                    } else {
                        guard.persisted.hub_url.clone()
                    }
                });
            let key = guard.persisted.access_key.clone();
            (hub, key, guard.identity.clone(), guard.capabilities.clone())
        };
        let parsed_hub = validate_mesh_hub_url(&clean_hub)?;
        Ok((clean_hub, parsed_hub, preserved_key, identity, caps))
    }

    async fn finish_hub_auth_locked(
        &self,
        clean_hub: String,
        parsed_hub: Url,
        preserved_key: Option<String>,
        identity: DeviceKeypair,
        caps: DeviceCapabilitiesDto,
        auth: AuthResponse,
    ) -> Result<MeshStatusView, String> {
        let prev_persisted = {
            let mut guard = self.inner.lock().await;
            let prev = guard.persisted.clone();
            guard.status = "connecting".to_owned();
            guard.last_error = None;
            guard.persisted = MeshPersistedState {
                hub_url: clean_hub,
                account_id: Some(auth.account_id),
                account_handle: Some(auth.handle),
                account_email: auth.email,
                account_display_name: auth.display_name,
                account_avatar_url: auth.avatar_url,
                session_token: Some(auth.session_token.clone()),
                access_key: preserved_key.clone(),
                anonymous: false,
                enabled: true,
                user_disabled: false,
                tun_enabled: prev.tun_enabled,
                tun_enabled_by_exit: prev.tun_enabled_by_exit,
                tun_name: prev.tun_name.clone(),
                last_mesh_ip: prev.last_mesh_ip.clone(),
                pending_name_sync: prev.pending_name_sync,
            };
            self.save_persisted(&guard.persisted);
            prev
        };

        match self
            .boot_node_inner(
                parsed_hub,
                Some(auth.session_token),
                preserved_key,
                identity,
                caps,
                false,
                false,
            )
            .await
        {
            Ok(view) => Ok(view),
            Err(err) => {
                let msg = match err {
                    BootNodeError::UnboundOnHub => "设备账号绑定失败".to_owned(),
                    BootNodeError::Other(m) => m,
                };
                let mut guard = self.inner.lock().await;
                guard.persisted = prev_persisted;
                self.save_persisted(&guard.persisted);
                guard.status = "error".to_owned();
                guard.last_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn hub_auth_providers(
        &self,
        hub_url: Option<String>,
    ) -> Result<(String, HubInfoResponse), String> {
        let (clean_hub, parsed_hub, preserved_key, identity, _) =
            self.prepare_hub_auth_target(hub_url, None).await?;
        let client = HubClient::new(parsed_hub, identity.secret_key)
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(k) = preserved_key {
            client.set_access_key(Some(k));
        }
        let info = client
            .hub_info()
            .await
            .map_err(|e| format!("无法连接认证服务器 {clean_hub}：{e}"))?;
        Ok((clean_hub, info))
    }

    pub async fn hub_send_email_code(
        &self,
        hub_url: Option<String>,
        email: String,
        purpose: Option<String>,
    ) -> Result<SendEmailCodeResponse, String> {
        let (_clean_hub, parsed_hub, preserved_key, identity, _) =
            self.prepare_hub_auth_target(hub_url, None).await?;
        let client = HubClient::new(parsed_hub, identity.secret_key)
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(k) = preserved_key {
            client.set_access_key(Some(k));
        }
        client
            .send_email_code(&SendEmailCodeRequest { email, purpose })
            .await
            .map_err(|e| format!("{e}"))
    }

    pub async fn hub_email_login(
        &self,
        hub_url: Option<String>,
        email: String,
        code: String,
        handle: Option<String>,
        password: Option<String>,
        device_name: Option<String>,
    ) -> Result<MeshStatusView, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let (clean_hub, parsed_hub, preserved_key, identity, caps) =
            self.prepare_hub_auth_target(hub_url, device_name).await?;
        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref k) = preserved_key {
            client.set_access_key(Some(k.clone()));
        }
        let auth = client
            .login_with_email_code(&EmailCodeLoginRequest {
                email,
                code,
                handle,
                password,
            })
            .await
            .map_err(|e| format!("邮箱验证码登录失败：{e}"))?;
        self.finish_hub_auth_locked(clean_hub, parsed_hub, preserved_key, identity, caps, auth)
            .await
    }

    pub async fn hub_register_ex(
        &self,
        hub_url: Option<String>,
        handle: Option<String>,
        email: Option<String>,
        code: Option<String>,
        password: String,
        display_name: Option<String>,
        device_name: Option<String>,
    ) -> Result<MeshStatusView, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        if password.len() < 6 {
            return Err("密码至少需要 6 位".into());
        }
        let (clean_hub, parsed_hub, preserved_key, identity, caps) =
            self.prepare_hub_auth_target(hub_url, device_name).await?;
        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref k) = preserved_key {
            client.set_access_key(Some(k.clone()));
        }
        let auth = client
            .register_account_ex(&RegisterAccountRequest {
                handle,
                email,
                code,
                password,
                display_name,
            })
            .await
            .map_err(|e| format!("注册账号失败：{e}"))?;
        self.finish_hub_auth_locked(clean_hub, parsed_hub, preserved_key, identity, caps, auth)
            .await
    }

    pub async fn hub_oauth_start(
        &self,
        hub_url: Option<String>,
        provider: String,
        client_kind: Option<String>,
    ) -> Result<(String, OAuthStartResponse), String> {
        let (clean_hub, parsed_hub, preserved_key, identity, _) =
            self.prepare_hub_auth_target(hub_url, None).await?;
        let client = HubClient::new(parsed_hub, identity.secret_key)
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(k) = preserved_key {
            client.set_access_key(Some(k));
        }
        let started = client
            .start_oauth(&provider, &OAuthStartRequest { client_kind })
            .await
            .map_err(|e| format!("发起第三方登录失败：{e}"))?;
        Ok((clean_hub, started))
    }

    pub async fn hub_oauth_poll(
        &self,
        hub_url: Option<String>,
        poll_id: String,
        poll_secret: String,
        device_name: Option<String>,
    ) -> Result<Value, String> {
        let (clean_hub, parsed_hub, preserved_key, identity, caps) =
            self.prepare_hub_auth_target(hub_url, device_name).await?;
        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref k) = preserved_key {
            client.set_access_key(Some(k.clone()));
        }
        let polled = client
            .poll_oauth(&OAuthPollRequest {
                poll_id,
                poll_secret,
            })
            .await
            .map_err(|e| format!("查询登录状态失败：{e}"))?;
        if polled.status == "completed" {
            if let Some(auth) = polled.auth {
                let _lifecycle = self.lifecycle_lock.lock().await;
                let view = self
                    .finish_hub_auth_locked(
                        clean_hub,
                        parsed_hub,
                        preserved_key,
                        identity,
                        caps,
                        auth,
                    )
                    .await?;
                return Ok(json!({
                    "status": "completed",
                    "mesh": view,
                }));
            }
        }
        Ok(json!({
            "status": polled.status,
            "error": polled.error,
        }))
    }

    pub async fn hub_auth(
        &self,
        register: bool,
        hub_url: Option<String>,
        handle: String,
        password: String,
        device_name: Option<String>,
    ) -> Result<MeshStatusView, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let (clean_hub, parsed_hub, preserved_key, identity, caps) =
            self.prepare_hub_auth_target(hub_url, device_name).await?;

        let clean_handle = handle.trim();
        if clean_handle.is_empty() || password.len() < 6 {
            return Err("账号名不能为空且密码至少 6 位".into());
        }

        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref k) = preserved_key {
            client.set_access_key(Some(k.clone()));
        }
        let auth = if register {
            client
                .register_account(clean_handle, &password)
                .await
                .map_err(|e| format!("注册 Hub 账号失败：{e}"))?
        } else {
            client
                .login(clean_handle, &password)
                .await
                .map_err(|e| format!("登录 Hub 账号失败：{e}"))?
        };

        self.finish_hub_auth_locked(clean_hub, parsed_hub, preserved_key, identity, caps, auth)
            .await
    }

    async fn teardown_local_mesh_locked(&self) {
        #[cfg(target_os = "linux")]
        self.stop_udp_watcher().await;
        self.network.shutdown_all().await;
        self.shutdown_ephemeral_and_loopback_forwards().await;
        self.stop_tun_internal().await;
        self.exit_suppressed.store(false, Ordering::Relaxed);
        self.standalone_control.clear_all();
        self.control_consent.clear_session_state();
        let prev_tunnels = {
            let mut guard = self.inner.lock().await;
            let prev_tunnels: Vec<OpenTunnelEntry> =
                guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.persisted.session_token = None;
            guard.persisted.account_id = None;
            guard.persisted.account_handle = None;
            guard.persisted.account_email = None;
            guard.persisted.account_display_name = None;
            guard.persisted.account_avatar_url = None;
            guard.persisted.access_key = None;
            guard.persisted.anonymous = false;
            guard.persisted.enabled = false;
            guard.persisted.user_disabled = true;
            guard.persisted.last_mesh_ip = None;
            guard.persisted.tun_enabled_by_exit = false;
            guard.status = "disabled".to_owned();
            guard.relay_url = None;
            guard.mesh_ip = None;
            guard.mesh_domain = None;
            guard.tun_last_error = None;
            guard.tun_exit_last_error = None;
            guard.last_error = None;
            self.save_persisted(&guard.persisted);
            prev_tunnels
        };

        let prev_node = self.node.write().await.take();
        {
            let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
            cache.nodes.clear();
            cache.acp_agents.clear();
            cache.workspaces.clear();
            cache.compute_catalogs.clear();
            cache.compute_catalogs_at = None;
        }

        for entry in prev_tunnels {
            let _ = tokio::time::timeout(Duration::from_secs(3), entry.tunnel.shutdown()).await;
        }
        if let Some(node) = prev_node {
            let _ = tokio::time::timeout(Duration::from_secs(3), node.hub_client().logout()).await;
            match Arc::try_unwrap(node) {
                Ok(owned) => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), owned.shutdown()).await;
                }
                Err(shared) => {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        shared.raw_endpoint().close(),
                    )
                    .await;
                }
            }
        }
    }

    /// Unbinds this device from its bound password account on the Hub and disconnects Mesh,
    /// returning cleanly to standalone local mode (`status = "disabled"`, `auth_mode = "none"`).
    pub async fn hub_unbind_account(&self) -> Result<MeshStatusView, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let hub = self.active_hub_client().await?;
        hub.unbind_device()
            .await
            .map_err(|e| format!("退出账号解绑失败：{e}"))?;
        self.teardown_local_mesh_locked().await;
        Ok(self.status_view().await)
    }

    pub async fn hub_logout(&self) -> Result<MeshStatusView, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        self.teardown_local_mesh_locked().await;
        Ok(self.status_view().await)
    }


    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let _lifecycle = self.lifecycle_lock.lock().await;
        #[cfg(target_os = "linux")]
        self.stop_udp_watcher().await;
        // Restore OS system proxy and tear down Exit/Jump proxies FIRST so slow TUN/node teardown
        // can never starve proxy restoration under launcher's 3-second shutdown budget.
        self.network.shutdown_all().await;
        self.shutdown_ephemeral_and_loopback_forwards().await;
        self.stop_tun_internal().await;
        let tunnels = {
            let mut guard = self.inner.lock().await;
            let tunnels: Vec<OpenTunnelEntry> = guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "disabled".to_owned();
            tunnels
        };
        let node = self.node.write().await.take();
        for entry in tunnels {
            let _ = tokio::time::timeout(Duration::from_secs(3), entry.tunnel.shutdown()).await;
        }
        if let Some(node) = node {
            // iroh endpoint close drains live QUIC connections for up to 60s; run it in the
            // background with a bounded timeout for both owned and shared arcs so shutdown never hangs.
            tokio::spawn(async move {
                match Arc::try_unwrap(node) {
                    Ok(owned) => {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            owned.shutdown(),
                        )
                        .await;
                    }
                    Err(shared) => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            shared.raw_endpoint().close(),
                        )
                        .await;
                    }
                }
            });
        }
    }

    /// Test / embedded helper: directly install a pre-built `MeshNode` attached to `router_slot`.
    pub async fn attach_started_node(
        &self,
        node: MeshNode,
        hub_url: String,
        account_id: String,
        account_handle: String,
    ) {
        self.stop_tun_internal().await;
        self.standalone_control
            .set_hub_signing_key(node.hub_signing_key());
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        node.set_control_handler(Some(native_control_handler(
            Arc::clone(&self.control_consent),
            Arc::clone(&self.peer_cache),
            Arc::clone(&self.standalone_control),
        )));
        node.set_forward_handler(Some(self.network.forward_handler()));
        node.set_group_voice_handler(
            self.group_voice_handler
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        );
        let relay_url = node.relay_url().to_string();
        {
            let mut guard = self.inner.lock().await;
            guard.persisted.hub_url = hub_url;
            guard.persisted.account_id = Some(account_id);
            guard.persisted.account_handle = Some(account_handle);
            guard.persisted.enabled = true;
            guard.status = "ready".to_owned();
            guard.relay_url = Some(relay_url);
            guard.last_error = None;
        }
        let node_arc = Arc::new(node);
        self.network.set_dns_node(Some(Arc::clone(&node_arc)));
        if let Some(old) = self.node.write().await.replace(node_arc) {
            match Arc::try_unwrap(old) {
                Ok(owned) => owned.shutdown().await,
                Err(shared) => shared.raw_endpoint().close().await,
            }
        }
    }

}
