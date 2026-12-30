use super::*;

pub(super) enum ActiveTunHandle {
    MeshOnly(Arc<MeshTunHandle>),
    ExitStack {
        stack: ExitStackHandle,
        #[cfg(target_os = "linux")]
        routing_guard: Option<LinuxExitRoutingGuard>,
        /// True when the Netlink policy rules could not be (re-)installed. The rules are gone
        /// while this is set, so the host's traffic would silently escape the exit: the next
        /// reconcile must retry the install instead of treating "no guard" as "not wanted".
        #[cfg(target_os = "linux")]
        routing_install_failed: bool,
    },
}

impl ActiveTunHandle {
    pub(super) fn status(&self) -> TunStatusSnapshot {
        match self {
            Self::MeshOnly(h) => h.status(),
            Self::ExitStack { stack, .. } => stack.status(),
        }
    }

    pub(super) fn is_exit_active(&self) -> bool {
        match self {
            Self::MeshOnly(_) => false,
            Self::ExitStack {
                #[cfg(target_os = "linux")]
                routing_guard,
                ..
            } => {
                #[cfg(target_os = "linux")]
                {
                    routing_guard.is_some()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            }
        }
    }

    pub(super) fn clear_dns_cache(&self) {
        if let Self::ExitStack { stack, .. } = self {
            stack.clear_dns_cache();
        }
    }

    pub(super) async fn update_peers(&self, peers: &[(EndpointId, Ipv4Addr)]) {
        match self {
            Self::MeshOnly(h) => h.update_peers(peers).await,
            Self::ExitStack { stack, .. } => stack.update_peers(peers).await,
        }
    }

    pub(super) fn tun_handle(&self) -> &Arc<MeshTunHandle> {
        match self {
            Self::MeshOnly(h) => h,
            Self::ExitStack { stack, .. } => stack.tun_handle(),
        }
    }

    pub(super) async fn set_hubnet_policy(&self, enabled: bool, allow_inbound: bool) {
        match self {
            Self::MeshOnly(h) => h.set_hubnet_policy(enabled, allow_inbound).await,
            Self::ExitStack { stack, .. } => stack.set_hubnet_policy(enabled, allow_inbound).await,
        }
    }

    pub(super) async fn shutdown(self) {
        match self {
            Self::MeshOnly(h) => h.shutdown().await,
            Self::ExitStack {
                stack,
                #[cfg(target_os = "linux")]
                mut routing_guard,
                ..
            } => {
                // Tear down Linux Netlink policy rules off the Tokio worker threads BEFORE closing
                // TUN so traffic restores cleanly without stalling async workers.
                #[cfg(target_os = "linux")]
                if let Some(mut guard) = routing_guard.take() {
                    let _ = tokio::task::spawn_blocking(move || {
                        guard.teardown();
                    })
                    .await;
                }
                stack.shutdown().await;
            }
        }
    }
}


/// Normalizes Linux transparent-exit underlay bypass IPs: strips non-routable/private IPs
/// (matching `astmora_mesh::tun`), prioritizes Hub + Relay IPs first, sorts & deduplicates
/// deterministically, and caps at 64 entries so `HashSet` relay iteration order or transient
/// private peer LAN addresses never trigger spurious Netlink rule teardowns.
#[cfg(any(target_os = "linux", test))]
pub(super) fn canonicalize_underlay_bypass_ips(
    core_ips: Vec<Ipv4Addr>,
    peer_ips: Vec<Ipv4Addr>,
) -> Vec<Ipv4Addr> {
    let mut core: Vec<Ipv4Addr> = core_ips
        .into_iter()
        .filter(|ip| astmora_mesh::is_routable_public_ipv4(*ip))
        .collect();
    core.sort_unstable();
    core.dedup();

    let mut peers: Vec<Ipv4Addr> = peer_ips
        .into_iter()
        .filter(|ip| astmora_mesh::is_routable_public_ipv4(*ip) && !core.contains(ip))
        .collect();
    peers.sort_unstable();
    peers.dedup();

    core.extend(peers);
    core.truncate(64);
    core
}


impl MeshManager {
    #[cfg(target_os = "linux")]
    pub(super) async fn stop_udp_watcher(&self) {
        if let Some(tx) = self.udp_watcher_stop.lock().await.take() {
            let _ = tx.send(true);
        }
    }


    pub async fn tun_status(&self) -> TunStatusSnapshot {
        if let Some(handle) = self.tun.lock().await.as_ref() {
            return handle.status();
        }
        let guard = self.inner.lock().await;
        TunStatusSnapshot {
            enabled: guard.persisted.tun_enabled,
            running: false,
            interface_name: guard
                .persisted
                .tun_name
                .clone()
                .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
            mesh_ip: guard.mesh_ip.clone(),
            cidr: ASTMORA_MESH_VIRTUAL_NET_CIDR.to_owned(),
            mtu: ASTMORA_MESH_TUN_MTU,
            peer_count: 0,
            tx_packets: 0,
            rx_packets: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            last_error: guard.tun_last_error.clone(),
        }
    }

    pub(super) async fn stop_tun_internal(&self) {
        let _tun_op = self.tun_op_lock.lock().await;
        self.stop_tun_internal_locked().await;
    }

    pub(super) async fn stop_tun_internal_locked(&self) {
        if let Some(handle) = self.tun.lock().await.take() {
            handle.shutdown().await;
        }
        #[cfg(target_os = "linux")]
        {
            *self
                .applied_exit_routing
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// Re-applies the Linux transparent-exit Netlink policy rules when a routing-relevant option
    /// changed since `start_tun_internal` installed them: remote advertised subnets, local bypass
    /// CIDRs, underlay bypass IPs, or iroh's bound UDP local ports.
    ///
    /// Without this the rules were installed exactly once — inside `start_tun_internal` — and the
    /// boot order starts the TUN before the first reconcile, when `active_remote_subnets()` is
    /// still empty. Remote SD-WAN subnets then stayed swallowed by the local LAN bypass rules
    /// forever, because `reconcile` only hot-updates the in-process router.
    #[cfg(target_os = "linux")]
    pub(super) async fn refresh_exit_routing_rules(&self) {
        let _tun_op = self.tun_op_lock.lock().await;
        // Cheap pre-check first so Mesh-only TUN hosts never pay for underlay DNS resolution.
        // A failed install counts as "active": the rules are gone and the host's traffic would
        // silently escape the exit, so the install has to be retried.
        let exit_active = {
            let tun = self.tun.lock().await;
            match tun.as_ref() {
                Some(ActiveTunHandle::ExitStack {
                    routing_guard,
                    routing_install_failed,
                    ..
                }) => routing_guard.is_some() || *routing_install_failed,
                _ => false,
            }
        };
        if !exit_active {
            return;
        }
        let Some(node) = self.active_node().await else {
            return;
        };
        // Build the fresh option set BEFORE taking the TUN lock (underlay DNS may block).
        let local_cidrs = self.network.local_physical_cidrs();
        let opts = self
            .build_linux_exit_routing_options(&node, &local_cidrs)
            .await;
        let fingerprint = format!("{opts:?}");
        if self
            .applied_exit_routing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            == Some(fingerprint.as_str())
        {
            // Nothing routing-relevant changed: never restart anything on a status poll.
            return;
        }
        let if_name = {
            let guard = self.inner.lock().await;
            guard
                .persisted
                .tun_name
                .clone()
                .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned())
        };

        // Extract the previous routing guard without holding `self.tun` across blocking Netlink I/O.
        let prev_guard = {
            let mut tun_guard = self.tun.lock().await;
            let Some(ActiveTunHandle::ExitStack {
                routing_guard,
                routing_install_failed,
                ..
            }) = tun_guard.as_mut()
            else {
                return;
            };
            if routing_guard.is_none() && !*routing_install_failed {
                return;
            }
            routing_guard.take()
        };

        tracing::info!(
            interface = %if_name,
            remote_subnets = opts.remote_subnet_cidrs.len(),
            "re-applying Linux transparent exit Netlink routing rules after routing options changed"
        );
        self.netlink_reapply_count.fetch_add(1, Ordering::Relaxed);

        let if_name_for_task = if_name.clone();
        let opts_for_task = opts.clone();
        let install_res = tokio::task::spawn_blocking(move || {
            // Rules are installed with `NLM_F_EXCL`, so the previous set must be removed first.
            if let Some(mut old) = prev_guard {
                old.teardown();
            }
            LinuxExitRoutingGuard::install_with_options(&if_name_for_task, &opts_for_task)
                .map_err(|err| err.to_string())
        })
        .await
        .unwrap_or_else(|e| Err(format!("Netlink 策略路由任务异常中断：{e}")));

        let mut reinstall_error: Option<String> = None;
        let mut orphaned_guard: Option<LinuxExitRoutingGuard> = None;
        {
            let mut tun_guard = self.tun.lock().await;
            if let Some(ActiveTunHandle::ExitStack {
                routing_guard,
                routing_install_failed,
                ..
            }) = tun_guard.as_mut()
            {
                let mut applied = self
                    .applied_exit_routing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match install_res {
                    Ok(guard) => {
                        *routing_guard = Some(guard);
                        *routing_install_failed = false;
                        *applied = Some(fingerprint);
                    }
                    Err(err) => {
                        *applied = None;
                        *routing_install_failed = true;
                        reinstall_error = Some(err);
                    }
                }
            } else if let Ok(guard) = install_res {
                orphaned_guard = Some(guard);
            }
        }
        if let Some(mut guard) = orphaned_guard {
            let _ = tokio::task::spawn_blocking(move || {
                guard.teardown();
            })
            .await;
            return;
        }
        if let Some(err) = reinstall_error {
            tracing::warn!(%err, "failed to re-apply Linux transparent exit routing rules");
            self.inner.lock().await.tun_exit_last_error = Some(err);
        } else {
            self.inner.lock().await.tun_exit_last_error = None;
        }
    }

    /// Updates the cached & persisted self Mesh IP, returning `true` if a previously known Mesh IP
    /// changed (signaling that an active local TUN must be rebound to the new IP).
    pub(super) async fn record_self_mesh_ip(&self, self_ip: String) -> bool {
        let mut guard = self.inner.lock().await;
        if guard.mesh_ip.as_deref() != Some(self_ip.as_str()) {
            let changed = guard.mesh_ip.is_some();
            guard.mesh_ip = Some(self_ip.clone());
            guard.persisted.last_mesh_ip = Some(self_ip);
            self.save_persisted(&guard.persisted);
            changed
        } else {
            if guard.persisted.last_mesh_ip.as_deref() != Some(self_ip.as_str()) {
                guard.persisted.last_mesh_ip = Some(self_ip);
                self.save_persisted(&guard.persisted);
            }
            false
        }
    }

    pub(super) async fn sync_tun_peers_from_nodes(&self, nodes: &[NodeSummary]) {
        let self_node_id = self.node_id().await;
        let mut self_ip_changed = false;
        if let Some(self_ip) = nodes
            .iter()
            .find(|n| n.node_id == self_node_id)
            .and_then(|n| n.mesh_ip.clone())
        {
            self_ip_changed = self.record_self_mesh_ip(self_ip).await;
        }
        let peers: Vec<(EndpointId, Ipv4Addr)> = nodes
            .iter()
            .filter(|n| {
                n.node_id != self_node_id
                    && matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
            })
            .filter_map(|n| {
                let ep = n.node_id.parse::<EndpointId>().ok()?;
                let ip = n.mesh_ip.as_deref()?.parse::<Ipv4Addr>().ok()?;
                Some((ep, ip))
            })
            .collect();
        let tun_running = self.tun.lock().await.is_some();
        if self_ip_changed && tun_running {
            // Rebind local `astmora0` immediately when our own Mesh IP was updated/compacted.
            let _ = Box::pin(self.start_tun_internal()).await;
        }
        if let Some(handle) = self.tun.lock().await.as_ref() {
            handle.update_peers(&peers).await;
        }
    }

    /// Builds the Linux transparent-exit Netlink policy routing options.
    ///
    /// Non-root hosts carrying only `CAP_NET_ADMIN` cannot isolate `astmora-server` by UID, so the
    /// Mesh underlay MUST be exempted explicitly — `iroh`'s bound QUIC UDP source ports plus the
    /// public Hub / Relay / Peer underlay IPs — otherwise the tunnel loops back into `astmora0`.
    #[cfg(target_os = "linux")]
    async fn build_linux_exit_routing_options(
        &self,
        node: &Arc<MeshNode>,
        local_cidrs: &[Ipv4Cidr],
    ) -> LinuxExitRoutingOptions {
        async fn push_resolved_ipv4(host: &str, port: u16, out: &mut Vec<Ipv4Addr>) {
            if let Ok(ip) = host.parse::<Ipv4Addr>() {
                if !out.contains(&ip) {
                    out.push(ip);
                }
                return;
            }
            if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
                for addr in addrs {
                    if let SocketAddr::V4(v4) = addr {
                        let ip = *v4.ip();
                        if !out.contains(&ip) {
                            out.push(ip);
                        }
                    }
                }
            }
        }

        let is_android = detect_is_android_linux();

        // 1. `iroh` bound local UDP ports: QUIC underlay must never be captured into `astmora0`.
        let mut iroh_udp_local_ports: Vec<u16> = node
            .raw_endpoint()
            .bound_sockets()
            .iter()
            .map(|addr| addr.port())
            .filter(|port| *port != 0)
            .collect();
        iroh_udp_local_ports.sort_unstable();
        iroh_udp_local_ports.dedup();

        // 2. Public underlay IPs: Hub + every active Relay + peers' direct addrs.
        //    Filter to routable public IPv4s, keep Hub+Relay IPs prioritized, and sort + dedup
        //    deterministically so HashSet relay order or irrelevant private peer LAN IPs never
        //    cause `refresh_exit_routing_rules()` to tear down and reinstall Netlink rules.
        let mut core_underlay_ips: Vec<Ipv4Addr> = Vec::new();
        let hub_url = node.hub_client().hub_url();
        if let Some(host) = hub_url.host_str() {
            let port = hub_url.port_or_known_default().unwrap_or(80);
            push_resolved_ipv4(host, port, &mut core_underlay_ips).await;
        }
        for relay in node.active_relay_urls() {
            let url: &Url = &relay;
            if let Some(host) = url.host_str() {
                let port = url.port_or_known_default().unwrap_or(80);
                push_resolved_ipv4(host, port, &mut core_underlay_ips).await;
            }
        }
        let mut peer_underlay_ips: Vec<Ipv4Addr> = Vec::new();
        if let Ok(cache) = self.peer_cache.read() {
            for peer in &cache.nodes {
                for addr in &peer.direct_addrs {
                    if let SocketAddr::V4(v4) = addr {
                        peer_underlay_ips.push(*v4.ip());
                    }
                }
            }
        }
        let underlay_bypass_ips =
            canonicalize_underlay_bypass_ips(core_underlay_ips, peer_underlay_ips);

        let (cfg_bypass_lan, exclude_cidrs) = self.network.exit_bypass_lan_and_cidrs();
        let mut local_bypass_cidrs = local_cidrs.to_vec();
        for cidr in exclude_cidrs {
            if !local_bypass_cidrs.contains(&cidr) {
                local_bypass_cidrs.push(cidr);
            }
        }
        local_bypass_cidrs.sort_unstable();
        local_bypass_cidrs.dedup();

        let mut remote_subnet_cidrs = self.network.active_remote_subnets();
        remote_subnet_cidrs.sort_unstable();
        remote_subnet_cidrs.dedup();
        remote_subnet_cidrs.truncate(16);

        LinuxExitRoutingOptions {
            local_bypass_cidrs,
            bypass_lan: !is_android && cfg_bypass_lan,
            remote_subnet_cidrs,
            underlay_bypass_ips,
            iroh_udp_local_ports,
            bypass_mark: LINUX_EXIT_BYPASS_SOCKET_MARK,
            is_android,
        }
    }

    pub(super) async fn start_tun_internal(&self) -> Result<TunStatusSnapshot, String> {
        let _tun_op = self.tun_op_lock.lock().await;
        self.start_tun_internal_locked().await
    }

    pub(super) async fn start_tun_internal_locked(&self) -> Result<TunStatusSnapshot, String> {
        self.stop_tun_internal_locked().await;
        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先连接 Astmora Hub".to_owned())?;

        let (mut mesh_ip_opt, if_name) = {
            let guard = self.inner.lock().await;
            (
                guard.mesh_ip.clone(),
                guard
                    .persisted
                    .tun_name
                    .clone()
                    .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
            )
        };
        let self_node_id = self.node_id().await;
        if mesh_ip_opt.is_none() {
            // Query Hub directly instead of calling `self.list_nodes()` so we never recursively
            // re-enter `start_tun_internal()` while holding `tun_op_lock`.
            if let Ok(resp) = node.hub_client().list_nodes().await {
                self.update_cached_nodes(&resp.nodes);
                if let Some(self_ip) = resp
                    .nodes
                    .iter()
                    .find(|n| n.node_id == self_node_id)
                    .and_then(|n| n.mesh_ip.clone())
                {
                    let _ = self.record_self_mesh_ip(self_ip).await;
                }
            }
            mesh_ip_opt = self.inner.lock().await.mesh_ip.clone();
        }
        let mesh_ip_str = mesh_ip_opt.ok_or_else(|| {
            "Hub 尚未为本机分配虚拟组网 IP（10.123.45.0/24），请先升级 Hub 后重试".to_owned()
        })?;
        let self_ip: Ipv4Addr = mesh_ip_str
            .parse()
            .map_err(|e| format!("无效的虚拟组网 IP '{mesh_ip_str}': {e}"))?;

        let cached_nodes = self
            .peer_cache
            .read()
            .map(|c| c.nodes.clone())
            .unwrap_or_default();
        let peers: Vec<(EndpointId, Ipv4Addr)> = cached_nodes
            .iter()
            .filter(|n| {
                n.node_id != self_node_id
                    && matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
            })
            .filter_map(|n| {
                let ep = n.node_id.parse::<EndpointId>().ok()?;
                let ip = n.mesh_ip.as_deref()?.parse::<Ipv4Addr>().ok()?;
                Some((ep, ip))
            })
            .collect();

        let want_tun_exit =
            self.network.tun_exit_enabled() && !self.exit_suppressed.load(Ordering::Relaxed);
        let active_handle = if want_tun_exit {
            // The open sequence blocks (ioctl + `ip` CLI + EBUSY retry): keep it off the
            // tokio worker threads.
            let real_tun = match open_system_tun_async(
                &if_name,
                self_ip,
                ASTMORA_MESH_TUN_PREFIX_LEN,
                ASTMORA_MESH_TUN_MTU,
            )
            .await
            {
                Ok(t) => t,
                Err(err) => {
                    let msg = err.to_string();
                    let mut guard = self.inner.lock().await;
                    guard.tun_last_error = Some(msg.clone());
                    guard.tun_exit_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };
            #[cfg(target_os = "linux")]
            let bypass_mark = Some(LINUX_EXIT_BYPASS_SOCKET_MARK);
            #[cfg(not(target_os = "linux"))]
            let bypass_mark = None;

            let stack = match start_exit_stack_with_tun(
                Arc::clone(&node),
                self.network.exit_router(),
                real_tun,
                self_ip,
                if_name.clone(),
                ASTMORA_MESH_TUN_MTU,
                &peers,
                ExitStackOptions {
                    bypass_socket_mark: bypass_mark,
                    traffic_counters: Some(self.network.tun_exit_counters()),
                    dns_resolver: Some(self.network.dns_resolver()),
                },
            ) {
                Ok(s) => s,
                Err(err) => {
                    let msg = err.to_string();
                    let mut guard = self.inner.lock().await;
                    guard.tun_last_error = Some(msg.clone());
                    guard.tun_exit_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };

            #[cfg(target_os = "linux")]
            {
                let local_cidrs = self.network.local_physical_cidrs();
                let routing_opts = self
                    .build_linux_exit_routing_options(&node, &local_cidrs)
                    .await;
                let fingerprint = format!("{routing_opts:?}");
                let if_name_for_task = if_name.clone();
                let install_res = tokio::task::spawn_blocking(move || {
                    LinuxExitRoutingGuard::install_with_options(&if_name_for_task, &routing_opts)
                        .map_err(|err| err.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(format!("Netlink 策略路由任务异常中断：{e}")));
                match install_res {
                    Ok(routing_guard) => {
                        *self
                            .applied_exit_routing
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(fingerprint);
                        self.inner.lock().await.tun_exit_last_error = None;
                        ActiveTunHandle::ExitStack {
                            stack,
                            routing_guard: Some(routing_guard),
                            routing_install_failed: false,
                        }
                    }
                    Err(msg) => {
                        stack.shutdown().await;
                        self.inner.lock().await.tun_exit_last_error = Some(msg.clone());
                        return Err(msg);
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let msg = if cfg!(target_os = "windows") {
                    "Windows 桌面端不支持 Linux Root 透明出口策略路由，请使用「一键开启系统代理」或本地混合代理"
                } else if cfg!(target_os = "macos") {
                    "macOS 桌面端不支持 Linux Root 透明出口策略路由，请使用「一键开启系统代理」或本地混合代理"
                } else {
                    "当前平台不支持 Linux Root 透明出口策略路由，请使用本地混合代理"
                }
                .to_owned();
                stack.shutdown().await;
                self.inner.lock().await.tun_exit_last_error = Some(msg.clone());
                return Err(msg);
            }
        } else {
            // Not running the transparent exit (Mesh-only TUN, or the exit was suppressed after a
            // failed install): remove any policy rules a previous run left behind, otherwise they
            // keep capturing the host's IPv4 traffic into a reader-less `astmora0`.
            #[cfg(target_os = "linux")]
            {
                let _ = tokio::task::spawn_blocking(astmora_mesh::sweep_stale_linux_exit_rules)
                    .await;
            }
            let handle = match MeshTunRouter::start_system_async(node, self_ip, if_name.clone()).await {
                Ok(h) => h,
                Err(err) => {
                    let msg = err.to_string();
                    self.inner.lock().await.tun_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };
            handle.update_peers(&peers).await;
            self.inner.lock().await.tun_exit_last_error = None;
            ActiveTunHandle::MeshOnly(Arc::new(handle))
        };

        let hubnet_cfg = self.network.hubnet_config();
        let hubnet_inbound = self.network.hubnet_allow_inbound();
        active_handle
            .set_hubnet_policy(hubnet_cfg.enabled, hubnet_inbound)
            .await;
        self.network
            .dns_resolver()
            .set_tun_handle(Some(Arc::downgrade(active_handle.tun_handle())));

        // Re-check persisted intent and connection state right before installing the handle:
        // if the user disabled TUN or logged out while TUN open/Netlink was in flight, tear it
        // down cleanly instead of installing an orphaned interface.
        let still_wanted = {
            let guard = self.inner.lock().await;
            let tun_wanted = guard.persisted.tun_enabled
                || (self.network.tun_exit_enabled()
                    && !self.exit_suppressed.load(Ordering::Relaxed));
            tun_wanted && guard.status != "disabled"
        };
        if !still_wanted || self.node.read().await.is_none() {
            active_handle.shutdown().await;
            #[cfg(target_os = "linux")]
            {
                *self
                    .applied_exit_routing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
            return Err("Mesh TUN 启动已被取消（已禁用或已断开连接）".to_owned());
        }

        let snapshot = active_handle.status();
        *self.tun.lock().await = Some(active_handle);
        self.inner.lock().await.tun_last_error = None;
        Ok(snapshot)
    }

    pub async fn set_tun_enabled(
        &self,
        enabled: bool,
        interface_name: Option<String>,
    ) -> Result<TunStatusSnapshot, String> {
        let clean_name = match interface_name {
            Some(raw) => {
                let t = raw.trim();
                if t.is_empty() {
                    None
                } else if t.len() > 15
                    || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err("虚拟网卡名称仅允许 1~15 位字母、数字、- 或 _".to_owned());
                } else {
                    Some(t.to_owned())
                }
            }
            None => None,
        };

        if !enabled {
            let _tun_op = self.tun_op_lock.lock().await;
            self.stop_tun_internal_locked().await;
            self.network.set_tun_exit_enabled_persisted(false);
            let (if_name, self_ip) = {
                let mut guard = self.inner.lock().await;
                guard.persisted.tun_enabled = false;
                guard.persisted.tun_enabled_by_exit = false;
                if let Some(name) = clean_name {
                    guard.persisted.tun_name = Some(name);
                }
                guard.tun_last_error = None;
                guard.tun_exit_last_error = None;
                self.save_persisted(&guard.persisted);
                (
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
            // User explicitly disabled TUN: tear down persistent `astmora0` & policy rule off worker threads.
            let _ = tokio::task::spawn_blocking(move || {
                astmora_mesh::destroy_persistent_tun(&if_name, self_ip, ASTMORA_MESH_TUN_PREFIX_LEN);
            })
            .await;
            return Ok(self.tun_status().await);
        }

        if self.node.read().await.is_none() {
            return Err("Mesh 尚未连接，请先接入组网后再开启虚拟网卡".to_owned());
        }

        {
            let mut guard = self.inner.lock().await;
            if let Some(name) = clean_name {
                guard.persisted.tun_name = Some(name);
            }
            guard.persisted.tun_enabled = true;
            guard.persisted.tun_enabled_by_exit = false;
            self.save_persisted(&guard.persisted);
        }

        match self.start_tun_internal().await {
            Ok(snap) => Ok(snap),
            Err(err) => {
                let mut guard = self.inner.lock().await;
                guard.persisted.tun_enabled = false;
                guard.persisted.tun_enabled_by_exit = false;
                guard.tun_last_error = Some(err.clone());
                self.save_persisted(&guard.persisted);
                Err(err)
            }
        }
    }

}
