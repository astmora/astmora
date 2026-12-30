use super::*;

fn is_android_mobile_host() -> bool {
    #[cfg(target_os = "linux")]
    {
        detect_is_android_linux()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

impl MeshManager {
    /// Background task that keeps cached remote Mesh peer presence, workspaces, and ACP catalogs
    /// warm for synchronous runtime lookups (`RemoteWorkspaceExecutor::device_context`,
    /// `RemoteAcpExecutor::list_agents`, `/api/clients`, `/api/devices`).
    pub fn spawn_peer_sync(&self) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            let mut shutdown_rx = manager.shutdown_tx.subscribe();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
            // Poll local physical IPv4s every 5s (pure local interface read, 0 network packets) so
            // Wi-Fi <-> cellular transitions notify iroh immediately without multi-second stalls,
            // while relaxing full remote peer catalog sync to 120s on Android hosts (vs 30s desktop).
            let mobile = is_android_mobile_host();
            let ip_poll_secs: u64 = 5;
            let full_sync_every: u64 = if mobile { 24 } else { 6 };
            let mut ticker = tokio::time::interval(Duration::from_secs(ip_poll_secs));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_physical_ips: Option<Vec<Ipv4Addr>> = None;
            let mut tick_count: u64 = 0;
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            return;
                        }
                    }
                    _ = ticker.tick() => {}
                }
                let mut network_changed = false;
                if let Some(node) = manager.active_node().await {
                    let cur_ips = crate::mesh_network::detect_local_physical_ipv4s();
                    if !cur_ips.is_empty() {
                        if let Some(ref prev) = last_physical_ips {
                            if prev != &cur_ips {
                                network_changed = true;
                                manager
                                    .network_changes_detected
                                    .fetch_add(1, Ordering::Relaxed);
                                *manager
                                    .last_network_change_at
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) =
                                    Some(chrono::Utc::now().to_rfc3339());
                                tracing::info!(
                                    previous = ?prev,
                                    current = ?cur_ips,
                                    "local physical IPv4 changed; notifying MeshNode of network change"
                                );
                                node.notify_network_change().await;
                            }
                        }
                        last_physical_ips = Some(cur_ips);
                    }
                } else {
                    last_physical_ips = None;
                }
                let run_peer_sync = network_changed || tick_count % full_sync_every == 0;
                tick_count = tick_count.wrapping_add(1);
                if !run_peer_sync {
                    continue;
                }
                let _ = manager.sync_hubnet_from_hub().await;
                if let Ok(nodes) = manager.list_nodes().await {
                    // Keep exit / subnet routing in sync with the refreshed node list (health
                    // flips, newly advertised subnets, nodes going offline) without another Hub
                    // round-trip.
                    let _ = manager.reconcile_network_with_nodes(&nodes).await;
                    let self_id = manager.self_node_id_cached();
                    for node in nodes {
                        let allowed = node.node_id != self_id
                            && node.online
                            && !is_non_workbench_peer(&node)
                            && (matches!(
                                node.relation,
                                PeerRelation::SelfAccount | PeerRelation::MeshGroup
                            ) || node.scopes.iter().any(|s| s == SCOPE_WORKBENCH));
                        if !allowed {
                            continue;
                        }
                        let _ = manager.fetch_remote_info(&node.node_id).await;
                    }
                }
            }
        })
    }


    pub async fn ping_node(&self, node_id: &str) -> Result<PingReport, String> {
        let peer_id: EndpointId = node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的节点 ID：{e}"))?;
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        let _ = node.sync_authorizations().await;
        node.ping(peer_id)
            .await
            .map_err(|e| format!("Mesh Ping 失败：{e}"))
    }

    /// Pings one node with a hard timeout for background Exit Node health probing.
    async fn probe_exit_node_rtt(&self, node_id: &str) -> Result<(u64, String), String> {
        let peer_id: EndpointId = node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的节点 ID：{e}"))?;
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        match tokio::time::timeout(
            Duration::from_secs(EXIT_PROBE_TIMEOUT_SECS),
            node.ping(peer_id),
        )
        .await
        {
            Ok(Ok(report)) => {
                let path = match report.path_kind {
                    astmora_mesh::PathKind::Direct(ref addr) => format!("direct:{addr}"),
                    astmora_mesh::PathKind::Relay(ref addr) => format!("relay:{addr}"),
                    astmora_mesh::PathKind::Unknown => "unknown".to_owned(),
                };
                Ok((report.rtt_ms, path))
            }
            Ok(Err(err)) => {
                node.retire_forward_conns_for_peer(peer_id);
                Err(format!("Mesh Ping 失败：{err}"))
            }
            Err(_) => {
                node.retire_forward_conns_for_peer(peer_id);
                Err(format!("Mesh Ping 超时（{EXIT_PROBE_TIMEOUT_SECS}s）"))
            }
        }
    }

    /// Runs one health-probe cycle over the pinned + currently effective Exit Nodes and
    /// reconciles routing when the health state flips (degrade / recover).
    async fn probe_exit_health_once(&self) {
        let Some(node) = self.active_node().await else {
            return;
        };
        let targets = self.network.exit_probe_targets();
        if targets.is_empty() {
            return;
        }
        let mut reconcile_needed = false;
        let mut any_failed = false;
        for node_id in targets {
            let name = self.network.candidate_name(&node_id);
            let outcome = match self.probe_exit_node_rtt(&node_id).await {
                Ok((rtt_ms, path)) => ExitProbeOutcome {
                    ok: true,
                    rtt_ms: Some(rtt_ms),
                    path: Some(path),
                    error: None,
                },
                Err(err) => {
                    any_failed = true;
                    ExitProbeOutcome {
                        ok: false,
                        rtt_ms: None,
                        path: None,
                        error: Some(err),
                    }
                }
            };
            let decision = self.network.record_exit_probe(&node_id, &name, outcome);
            reconcile_needed |= decision.reconcile_needed;
        }
        // Only perform an extra Hub auth sync on probe failure; healthy ticks already share the
        // endpoint's 90s keepalive auth sync without adding extra HTTP round-trips every probe.
        if any_failed {
            let _ = node.sync_authorizations().await;
        }
        if reconcile_needed {
            let nodes = self.load_fresh_or_cached_nodes().await;
            let _ = self.reconcile_network_with_nodes(&nodes).await;
        }
    }

    /// Background task that probes the pinned / effective Exit Node so unhealthy exits are
    /// detected and failed over even when the node stays "online" from Hub's point of view.
    pub fn spawn_exit_health_probe(&self) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let interval_secs = if is_android_mobile_host() {
                EXIT_PROBE_INTERVAL_SECS.max(30)
            } else {
                EXIT_PROBE_INTERVAL_SECS
            };
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                manager.probe_exit_health_once().await;
            }
        })
    }


    fn forward_dial_with_retire_fn(&self) -> astmora_mesh::ForwardDialWithRetireFn {
        let node_slot = Arc::clone(&self.node);
        Arc::new(move |peer: EndpointId| {
            let node_slot = Arc::clone(&node_slot);
            Box::pin(async move {
                let node = { node_slot.read().await.clone() }
                    .ok_or_else(|| "Mesh 尚未就绪，无法建立跳板转发通道".to_owned())?;
                let (send, recv, conn) = node
                    .open_forward_stream_with_conn(peer)
                    .await
                    .map_err(|e| format!("打开跳板 QUIC 通道失败：{e}"))?;
                let retire: astmora_mesh::ForwardRetireFn = Box::new(move || {
                    node.retire_forward_conn(peer, &conn);
                });
                Ok((send, recv, retire))
            })
        })
    }

    pub(super) async fn reconcile_network_with_nodes(&self, nodes: &[NodeSummary]) -> MeshNetworkStatusView {
        let self_node_id = self.node_id().await;
        let active_node = self.node.read().await.clone();
        let mesh_ready = active_node.is_some();
        let dial = if mesh_ready {
            Some(self.forward_dial_with_retire_fn())
        } else {
            None
        };
        let (exit_changed, effective_ep) = self
            .network
            .reconcile_with_retire(mesh_ready, dial, &self_node_id, nodes)
            .await;
        // Re-apply the Linux Netlink policy rules when this reconcile changed a routing-relevant
        // option (remote advertised subnets, local bypass CIDRs, underlay IPs, iroh UDP ports).
        #[cfg(target_os = "linux")]
        self.refresh_exit_routing_rules().await;
        if exit_changed {
            // Flush Split-DNS cache whenever the effective exit node changes (e.g. boot
            // `None -> Some(exit)`, health failover, or recovery) so stale/poisoned answers
            // resolved before the switch do not linger for 5 minutes.
            if let Some(handle) = self.tun.lock().await.as_ref() {
                handle.clear_dns_cache();
            }
            if let (Some(node), Some(ep)) = (active_node.clone(), effective_ep) {
                tokio::spawn(async move {
                    let _ = node.warm_forward_connection(ep).await;
                });
            }
        }
        let tun_exit_active = self
            .tun
            .lock()
            .await
            .as_ref()
            .is_some_and(ActiveTunHandle::is_exit_active);
        let tun_exit_error = if tun_exit_active {
            None
        } else if self.network.tun_exit_enabled() {
            // Transparent exit is still wanted but not running: always surface the reason, even when
            // the host probe says "unsupported" (e.g. `CAP_NET_ADMIN` lost after an upgrade).
            self.inner.lock().await.tun_exit_last_error.clone()
        } else {
            None
        };
        let mut view = self
            .network
            .status_view(mesh_ready, &self_node_id, nodes, tun_exit_active, tun_exit_error)
            .await;
        let (fwd_path, fwd_age_secs, retired_fwd_conns) = match active_node.as_ref() {
            Some(node) => {
                let pool_snap = effective_ep.and_then(|ep| node.inspect_forward_pool(ep));
                (
                    pool_snap.as_ref().map(|s| s.path.clone()),
                    pool_snap.map(|s| s.age_secs),
                    node.fwd_conns_retired_total(),
                )
            }
            None => (None, None, 0),
        };
        view.diagnostics = Some(MeshNetworkDiagnostics {
            active_exit_fwd_path: fwd_path,
            active_exit_fwd_age_secs: fwd_age_secs,
            retired_fwd_conns,
            boot_reconnect_attempts: self.boot_reconnect_attempts.load(Ordering::Relaxed),
            network_changes_detected: self.network_changes_detected.load(Ordering::Relaxed),
            last_network_change_at: self
                .last_network_change_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            netlink_reapply_count: self.netlink_reapply_count.load(Ordering::Relaxed),
        });
        view
    }

    async fn load_fresh_or_cached_nodes(&self) -> Vec<NodeSummary> {
        if let Ok(fresh) = self.list_nodes().await {
            return fresh;
        }
        self.peer_cache
            .read()
            .map(|c| c.nodes.clone())
            .unwrap_or_default()
    }

    pub async fn network_status(&self) -> MeshNetworkStatusView {
        let nodes = self.load_fresh_or_cached_nodes().await;
        self.reconcile_network_with_nodes(&nodes).await
    }

    pub async fn update_exit_network(
        &self,
        patch: ExitNetworkPatch,
    ) -> Result<MeshNetworkStatusView, String> {
        let caps = self.network.host_capabilities().clone();
        if patch.tun_exit_enabled == Some(true) && !caps.tun_exit_supported {
            return Err(caps
                .tun_exit_unavailable_reason
                .unwrap_or_else(|| "当前环境不支持 Root 透明出口".to_owned()));
        }
        if patch.tun_exit_enabled == Some(true) && self.node.read().await.is_none() {
            return Err("Mesh 尚未连接，请先连接 Astmora Hub 后再开启透明全局出口(TUN)".to_owned());
        }
        if patch.system_proxy_enabled == Some(true)
            && patch.tun_exit_enabled.is_none()
            && self.network.tun_exit_enabled()
        {
            return Err("透明全局出口(TUN)已开启，请先关闭 TUN 出口再启用系统代理".to_owned());
        }
        // An explicit user toggle always clears any boot-time suppression.
        if patch.tun_exit_enabled.is_some() {
            self.exit_suppressed.store(false, Ordering::Relaxed);
        }
        if patch.system_proxy_enabled == Some(true) && !caps.system_proxy_supported {
            return Err(caps
                .system_proxy_unavailable_reason
                .unwrap_or_else(|| "当前环境不支持桌面系统代理".to_owned()));
        }
        if patch.system_proxy_enabled == Some(true) && self.node.read().await.is_none() {
            return Err("Mesh 尚未连接，请先连接 Astmora Hub 后再开启桌面系统代理".to_owned());
        }

        let self_node_id = self.node_id().await;
        if let Some(Some(ref raw_id)) = patch.exit_node_id {
            let clean = raw_id.trim();
            if !clean.is_empty() {
                let nodes = self.load_fresh_or_cached_nodes().await;
                // Hub ids are lowercase hex; reject against the canonical form so an uppercase pin
                // cannot slip past the guard and then silently never match during reconcile.
                crate::mesh_network::reject_non_exit_pin(&nodes, &clean.to_ascii_lowercase())?;
            }
        }
        let prev_tun_exit = self.network.tun_exit_enabled();
        let prev_sys_proxy = self.network.system_proxy_enabled();
        let caps_changed = self.network.update_exit_config(patch, &self_node_id)?;
        let next_tun_exit = self.network.tun_exit_enabled();
        let next_sys_proxy = self.network.system_proxy_enabled();
        if prev_sys_proxy && !next_sys_proxy {
            self.network.mark_system_proxy_force_clear();
        }
        if caps_changed {
            let mut caps = {
                let mut guard = self.inner.lock().await;
                self.network.apply_capabilities(&mut guard.capabilities);
                guard.capabilities.clone()
            };
            caps.extra.insert("control_v1".to_owned(), json!(true));
            #[cfg(feature = "desktop-control")]
            caps.extra.insert("webrtc_v1".to_owned(), json!(true));
            if let Some(node) = self.active_node().await {
                node.set_capabilities(caps);
                if let Err(err) = node.publish_now().await {
                    tracing::warn!(%err, "failed to republish exit capabilities to Hub");
                }
            }
        }
        let nodes = self.load_fresh_or_cached_nodes().await;
        // Reconcile exit_router first so the L3 exit stack immediately sees the updated exit node & bypass rules.
        let _ = self.reconcile_network_with_nodes(&nodes).await;

        if next_tun_exit != prev_tun_exit {
            if next_tun_exit {
                let (prev_tun_persisted, prev_tun_by_exit) = {
                    let mut guard = self.inner.lock().await;
                    let prev_en = guard.persisted.tun_enabled;
                    let prev_by_exit = guard.persisted.tun_enabled_by_exit;
                    if !prev_en {
                        guard.persisted.tun_enabled = true;
                        guard.persisted.tun_enabled_by_exit = true;
                    }
                    guard.tun_exit_last_error = None;
                    self.save_persisted(&guard.persisted);
                    (prev_en, prev_by_exit)
                };
                if let Err(err) = self.start_tun_internal().await {
                    // Revert tun_exit_enabled (and system_proxy_enabled if turning on TUN exit
                    // turned it off) on failure, and restore plain Mesh TUN if it was previously running.
                    self.network.set_tun_exit_enabled_persisted(false);
                    if prev_sys_proxy && !next_sys_proxy {
                        self.network.set_system_proxy_enabled_persisted(true);
                    }
                    {
                        let mut guard = self.inner.lock().await;
                        guard.persisted.tun_enabled = prev_tun_persisted;
                        guard.persisted.tun_enabled_by_exit = prev_tun_by_exit;
                        guard.tun_exit_last_error = Some(err.clone());
                        self.save_persisted(&guard.persisted);
                    }
                    if prev_tun_persisted {
                        let _ = self.start_tun_internal().await;
                    }
                    if prev_sys_proxy && !next_sys_proxy {
                        let _ = self.reconcile_network_with_nodes(&nodes).await;
                    }
                    return Err(err);
                }
            } else {
                // Turning OFF Root transparent exit: tear down exit stack + Netlink rules cleanly.
                // If TUN was only auto-enabled by `tun_exit_enabled`, turn TUN back off as well.
                let (keep_mesh_tun, if_name, self_ip) = {
                    let mut guard = self.inner.lock().await;
                    guard.tun_exit_last_error = None;
                    if guard.persisted.tun_enabled_by_exit {
                        guard.persisted.tun_enabled = false;
                        guard.persisted.tun_enabled_by_exit = false;
                        self.save_persisted(&guard.persisted);
                    }
                    (
                        guard.persisted.tun_enabled,
                        guard
                            .persisted
                            .tun_name
                            .clone()
                            .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
                        guard
                            .mesh_ip
                            .as_deref()
                            .and_then(|s| s.parse::<Ipv4Addr>().ok()),
                    )
                };
                if keep_mesh_tun && self.node.read().await.is_some() {
                    let _ = self.start_tun_internal().await;
                } else {
                    let _tun_op = self.tun_op_lock.lock().await;
                    self.stop_tun_internal_locked().await;
                    let _ = tokio::task::spawn_blocking(move || {
                        astmora_mesh::destroy_persistent_tun(
                            &if_name,
                            self_ip,
                            ASTMORA_MESH_TUN_PREFIX_LEN,
                        );
                    })
                    .await;
                }
            }
        } else if next_tun_exit {
            // Exit node or bypass rules changed while Root transparent exit is active: flush DNS cache immediately.
            if let Some(handle) = self.tun.lock().await.as_ref() {
                handle.clear_dns_cache();
            }
        }

        let view = self.reconcile_network_with_nodes(&nodes).await;
        if let Some(tun) = self.tun.lock().await.as_ref() {
            let hubnet = self.network.hubnet_config();
            tun.set_hubnet_policy(hubnet.enabled, self.network.hubnet_allow_inbound())
                .await;
        }
        if !prev_sys_proxy && next_sys_proxy && !view.system_proxy_active {
            self.network.set_system_proxy_enabled_persisted(false);
            let err = view
                .system_proxy_error
                .clone()
                .or_else(|| view.last_error.clone())
                .unwrap_or_else(|| "应用桌面系统代理失败".to_owned());
            return Err(err);
        }
        Ok(view)
    }

    pub async fn create_jump_rule(
        &self,
        req: CreateJumpRuleRequest,
    ) -> Result<MeshNetworkStatusView, String> {
        let self_node_id = self.node_id().await;
        let nodes = self.load_fresh_or_cached_nodes().await;
        let _ = self
            .network
            .create_jump_rule(req, &self_node_id, &nodes)?;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn update_jump_rule(
        &self,
        id: &str,
        req: UpdateJumpRuleRequest,
    ) -> Result<MeshNetworkStatusView, String> {
        let self_node_id = self.node_id().await;
        let nodes = self.load_fresh_or_cached_nodes().await;
        let _ = self
            .network
            .update_jump_rule(id, req, &self_node_id, &nodes)?;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn delete_jump_rule(&self, id: &str) -> Result<MeshNetworkStatusView, String> {
        if !self.network.delete_jump_rule(id) {
            return Err("未找到指定的跳板规则".to_owned());
        }
        let nodes = self.load_fresh_or_cached_nodes().await;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn probe_network_target(
        &self,
        jump_node_id: &str,
        host: &str,
        port: u16,
        purpose: astmora_mesh::ForwardPurpose,
    ) -> Result<Value, String> {
        let peer: EndpointId = jump_node_id
            .trim()
            .parse()
            .map_err(|_| format!("无效的节点 ID：{jump_node_id}"))?;
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先等待组网就绪".to_owned())?;
        let (rtt_ms, resolved) =
            astmora_mesh::probe_forward_target(&node, peer, host, port, purpose).await?;
        Ok(format_probe_summary(rtt_ms, resolved))
    }

    async fn insert_capped_forward(
        map: &Mutex<HashMap<String, TimedForwardEntry>>,
        key: String,
        proxy: astmora_mesh::TcpForwardProxy,
    ) -> u16 {
        let local_port = proxy.local_addr().port();
        let mut to_shutdown: Vec<astmora_mesh::TcpForwardProxy> = Vec::new();
        let chosen_port = {
            let mut guard = map.lock().await;
            let dead_keys: Vec<String> = guard
                .iter()
                .filter(|(_, e)| !e.proxy.is_alive())
                .map(|(k, _)| k.clone())
                .collect();
            for dead_key in dead_keys {
                if let Some(dead) = guard.remove(&dead_key) {
                    to_shutdown.push(dead.proxy);
                }
            }
            if let Some(existing) = guard.get_mut(&key) {
                if existing.proxy.is_alive() {
                    existing.last_used = Instant::now();
                    let existing_port = existing.proxy.local_addr().port();
                    to_shutdown.push(proxy);
                    existing_port
                } else {
                    if let Some(old) = guard.insert(
                        key,
                        TimedForwardEntry {
                            proxy,
                            last_used: Instant::now(),
                        },
                    ) {
                        to_shutdown.push(old.proxy);
                    }
                    local_port
                }
            } else {
                while guard.len() >= MAX_EPHEMERAL_TCP_FORWARDS {
                    let oldest_key = guard
                        .iter()
                        .min_by_key(|(_, e)| e.last_used)
                        .map(|(k, _)| k.clone());
                    let Some(evict_key) = oldest_key else {
                        break;
                    };
                    if let Some(evicted) = guard.remove(&evict_key) {
                        to_shutdown.push(evicted.proxy);
                    }
                }
                if let Some(prev) = guard.insert(
                    key,
                    TimedForwardEntry {
                        proxy,
                        last_used: Instant::now(),
                    },
                ) {
                    to_shutdown.push(prev.proxy);
                }
                local_port
            }
        };
        for old in to_shutdown {
            let _ = tokio::time::timeout(Duration::from_secs(2), old.shutdown()).await;
        }
        chosen_port
    }

    /// Opens (or reuses an existing) encrypted Mesh P2P TCP forward tunnel (`127.0.0.1:0 ->
    /// <remote_host>:<remote_port>`) on the target peer, returning the bound local port so native
    /// desktop clients (FreeRDP / mstsc / SSH) can connect directly with zero VPN or port mapping.
    pub async fn open_ephemeral_tcp_forward(
        &self,
        target_node_id: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<u16, String> {
        self.open_ephemeral_tcp_forward_with_bind(target_node_id, remote_host, remote_port, false)
            .await
    }

    /// Opens (or reuses an existing) encrypted Mesh P2P TCP forward tunnel, defaulting to
    /// `127.0.0.1:0` unless `bind_lan == true` is explicitly requested by a local caller.
    pub async fn open_ephemeral_tcp_forward_with_bind(
        &self,
        target_node_id: &str,
        remote_host: &str,
        remote_port: u16,
        bind_lan: bool,
    ) -> Result<u16, String> {
        let clean_id = target_node_id.trim();
        let peer: EndpointId = clean_id
            .parse()
            .map_err(|_| format!("无效的节点 ID：{clean_id}"))?;
        let bind_addr = if bind_lan { "0.0.0.0:0" } else { "127.0.0.1:0" };
        let key = format!(
            "{clean_id}:{remote_host}:{remote_port}:{}",
            if bind_lan { "lan" } else { "loopback" }
        );

        {
            let mut guard = self.ephemeral_fwds.lock().await;
            if let Some(existing) = guard.get_mut(&key) {
                if existing.proxy.is_alive() {
                    existing.last_used = Instant::now();
                    return Ok(existing.proxy.local_addr().port());
                }
                if let Some(dead) = guard.remove(&key) {
                    drop(guard);
                    let _ = tokio::time::timeout(Duration::from_secs(2), dead.proxy.shutdown())
                        .await;
                }
            }
        }

        // Fast reachability probe so closed RDP (3389) fails immediately with a clear reason.
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先等待组网就绪".to_owned())?;
        astmora_mesh::probe_forward_target(
            &node,
            peer,
            remote_host,
            remote_port,
            astmora_mesh::ForwardPurpose::Jump,
        )
        .await
        .map_err(|e| {
            format!(
                "目标主机端口 {remote_host}:{remote_port} 不可达（请确认已开启 Windows 远程桌面 RDP）：{e}"
            )
        })?;

        let dial = self.forward_dial_with_retire_fn();
        let proxy = astmora_mesh::TcpForwardProxy::start_with_retire(
            dial,
            peer,
            bind_addr,
            remote_host.to_owned(),
            remote_port,
        )
        .await?;
        Ok(Self::insert_capped_forward(&self.ephemeral_fwds, key, proxy).await)
    }

    /// Opens (or reuses an existing) loopback-only encrypted Mesh P2P TCP forward tunnel
    /// (`127.0.0.1:0 -> <remote_host>:<remote_port>`) routed through `target_node_id`'s network.
    /// Used by managed plugin runtimes (authorized by host token + `network_domains` allowlist)
    /// to reach private LAN / IP-whitelisted services via any trusted Astmora Mesh peer.
    pub async fn open_loopback_tcp_forward(
        &self,
        target_node_id: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<u16, String> {
        let clean_id = target_node_id.trim();
        let peer: EndpointId = clean_id
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean_id}"))?;
        let key = format!("{clean_id}:{remote_host}:{remote_port}");

        {
            let mut guard = self.loopback_fwds.lock().await;
            if let Some(existing) = guard.get_mut(&key) {
                if existing.proxy.is_alive() {
                    existing.last_used = Instant::now();
                    return Ok(existing.proxy.local_addr().port());
                }
                if let Some(dead) = guard.remove(&key) {
                    drop(guard);
                    let _ = tokio::time::timeout(Duration::from_secs(2), dead.proxy.shutdown())
                        .await;
                }
            }
        }

        // Fast reachability probe through target Mesh peer before binding local port
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Astmora Mesh 尚未连接，请先等待组网就绪".to_owned())?;
        astmora_mesh::probe_forward_target(
            &node,
            peer,
            remote_host,
            remote_port,
            astmora_mesh::ForwardPurpose::Jump,
        )
        .await
        .map_err(|e| {
            format!(
                "经由 Mesh 节点转发访问 {remote_host}:{remote_port} 失败（请确认目标节点在线且已允许跳板转发）：{e}"
            )
        })?;

        let dial = self.forward_dial_with_retire_fn();
        let proxy = astmora_mesh::TcpForwardProxy::start_with_retire(
            dial,
            peer,
            "127.0.0.1:0",
            remote_host.to_owned(),
            remote_port,
        )
        .await?;
        Ok(Self::insert_capped_forward(&self.loopback_fwds, key, proxy).await)
    }

    pub fn set_web_ui_ingress_port(&self, port: Option<u16>) {
        self.network.set_web_ui_ingress_port(port);
    }

    pub fn set_capture_proxy_port(&self, port: Option<u16>) {
        self.network.set_capture_proxy_port(port);
    }

    pub fn capture_proxy_port(&self) -> Option<u16> {
        self.network.capture_proxy_port()
    }

    pub async fn list_domain_routes(
        &self,
    ) -> Result<astmora_mesh::DomainRouteListResponse, String> {
        let hub = self.active_hub_client().await?;
        hub.list_domain_routes()
            .await
            .map_err(|e| format!("查询公网域名路由失败：{e}"))
    }

    pub async fn create_domain_route(
        &self,
        req: astmora_mesh::CreateDomainRouteRequest,
    ) -> Result<astmora_mesh::DomainRouteView, String> {
        let hub = self.active_hub_client().await?;
        hub.create_domain_route(&req)
            .await
            .map_err(|e| format!("创建公网域名路由失败：{e}"))
    }

    pub async fn update_domain_route(
        &self,
        id: &str,
        req: astmora_mesh::UpdateDomainRouteRequest,
    ) -> Result<astmora_mesh::DomainRouteView, String> {
        let hub = self.active_hub_client().await?;
        hub.update_domain_route(id, &req)
            .await
            .map_err(|e| format!("更新公网域名路由失败：{e}"))
    }

    pub async fn delete_domain_route(&self, id: &str) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.delete_domain_route(id)
            .await
            .map_err(|e| format!("删除公网域名路由失败：{e}"))
    }
}
