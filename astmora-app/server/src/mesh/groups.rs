use super::*;

impl MeshManager {
    // ========================================================================
    // Multi-Group Device Mesh Management (Hub-managed + Local Unseal)
    // ========================================================================

    pub(super) async fn local_secret_key(&self) -> astmora_mesh::SecretKey {
        self.inner.lock().await.identity.secret_key.clone()
    }

    fn unseal_mesh_group_invites_with_key(
        secret_key: &astmora_mesh::SecretKey,
        group: &mut MeshGroupView,
    ) {
        let aad = format!("mesh_group_invite:{}", group.id);
        if let Some(ref mut inv) = group.active_invite {
            if inv.code.is_none() {
                if let Some(ref sealed) = inv.code_sealed {
                    if let Ok(plain) = unseal_for_node(secret_key, aad.as_bytes(), sealed) {
                        if let Ok(code_str) = String::from_utf8(plain) {
                            inv.code = Some(code_str);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn unseal_control_invite_with_key(
        secret_key: &astmora_mesh::SecretKey,
        inv: &mut ControlInviteView,
    ) {
        if inv.code.is_none() {
            if let Some(ref sealed) = inv.code_sealed {
                let aad = format!("control_invite:{}", inv.kind.as_str());
                if let Ok(plain) = unseal_for_node(secret_key, aad.as_bytes(), sealed) {
                    if let Ok(code_str) = String::from_utf8(plain) {
                        inv.code = Some(code_str);
                    }
                }
            }
        }
    }

    pub(super) async fn refresh_mesh_auth_and_nodes(&self) {
        let _ = self.sync_authorizations().await;
        let _ = self.sync_hubnet_from_hub().await;
        let _ = self.list_nodes().await;
    }

    pub async fn sync_hubnet_from_hub(&self) -> Result<astmora_mesh::HubNetConfig, String> {
        let hub = self.active_hub_client().await?;
        let info = hub
            .hub_info()
            .await
            .map_err(|e| format!("查询 HubNet 全局私网配置失败：{e}"))?;
        let hubnet = info.hubnet;
        self.network.set_hubnet_config(hubnet.clone());
        let allow_inbound = self.network.hubnet_allow_inbound();
        if let Some(tun) = self.tun.lock().await.as_ref() {
            tun.set_hubnet_policy(hubnet.enabled, allow_inbound).await;
        }
        Ok(hubnet)
    }

    pub async fn set_device_mesh_domain(
        &self,
        node_id: &str,
        mesh_domain: Option<&str>,
    ) -> Result<astmora_mesh::proto::DeviceView, String> {
        let hub = self.active_hub_client().await?;
        let updated = hub
            .set_device_mesh_domain(node_id, mesh_domain)
            .await
            .map_err(|e| format!("修改设备私网域名失败：{e}"))?;
        let self_node_id = self.node_id().await;
        if updated.node_id.eq_ignore_ascii_case(&self_node_id) {
            self.inner.lock().await.mesh_domain = updated.mesh_domain.clone();
        }
        let _ = self.list_nodes().await;
        Ok(updated)
    }

    pub async fn set_device_mesh_ip(
        &self,
        node_id: &str,
        mesh_ip: &str,
        swap: bool,
    ) -> Result<astmora_mesh::proto::SetDeviceMeshIpResponse, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .set_device_mesh_ip(node_id, mesh_ip, swap)
            .await
            .map_err(|e| format!("修改设备 Mesh IP 失败：{e}"))?;
        let _ = self.list_nodes().await;
        Ok(resp)
    }

    pub(super) async fn sync_self_name_from_hub(&self, hub_name: &str) {
        let clean = hub_name.trim();
        if clean.is_empty() {
            return;
        }
        let clean_owned: String = clean.chars().take(64).collect();
        let mut guard = self.inner.lock().await;
        if guard.persisted.pending_name_sync {
            return;
        }
        if guard.identity.name != clean_owned {
            guard.identity.name = clean_owned;
            if let Err(err) = astmora_mesh::identity::save_device_keypair(
                &astmora_mesh::identity::device_key_path(&self.home),
                &guard.identity,
            ) {
                tracing::warn!(%err, "failed to save Hub-synced device name locally");
            }
        }
    }

    pub async fn rename_device(
        &self,
        target_node_id: Option<&str>,
        raw_name: &str,
    ) -> Result<MeshRenameDeviceResult, String> {
        let clean = raw_name.trim();
        if clean.is_empty() {
            return Err("设备名称不能为空".to_owned());
        }
        if clean.chars().count() > 64 {
            return Err("设备名称长度不能超过 64 个字符".to_owned());
        }
        if clean.chars().any(char::is_control) {
            return Err("设备名称不能包含控制字符".to_owned());
        }
        let clean_owned = clean.to_owned();
        let self_node_id = self.node_id().await;
        let resolved_target = target_node_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("self"))
            .unwrap_or(self_node_id.as_str());
        let is_self = resolved_target.eq_ignore_ascii_case(&self_node_id);

        if is_self {
            if let Ok(hub) = self.active_hub_client().await {
                let updated = hub
                    .patch_device(
                        &self_node_id,
                        &PatchDeviceRequest {
                            name: Some(clean_owned.clone()),
                            capabilities: None,
                        },
                    )
                    .await
                    .map_err(|e| format!("修改设备名称失败：{e}"))?;
                let effective_name = updated.name.trim().to_owned();
                {
                    let mut guard = self.inner.lock().await;
                    guard.identity.name = effective_name.clone();
                    guard.persisted.pending_name_sync = false;
                    let _ = astmora_mesh::identity::save_device_keypair(
                        &astmora_mesh::identity::device_key_path(&self.home),
                        &guard.identity,
                    );
                    self.save_persisted(&guard.persisted);
                }
                if let Ok(mut cache) = self.peer_cache.write() {
                    if let Some(node) = cache
                        .nodes
                        .iter_mut()
                        .find(|n| n.node_id.eq_ignore_ascii_case(&self_node_id))
                    {
                        node.name = effective_name.clone();
                    }
                }
                let _ = self.list_nodes().await;
                self.standalone_control.emit_event(json!({
                    "type": "mesh_group_changed",
                    "group_id": "",
                    "reason": "device_renamed",
                }));
                return Ok(MeshRenameDeviceResult {
                    node_id: self_node_id,
                    name: effective_name,
                    is_self: true,
                    synced_to_hub: true,
                });
            }

            // Standalone / offline mode: persist locally and push on next Hub boot.
            {
                let mut guard = self.inner.lock().await;
                guard.identity.name = clean_owned.clone();
                astmora_mesh::identity::save_device_keypair(
                    &astmora_mesh::identity::device_key_path(&self.home),
                    &guard.identity,
                )
                .map_err(|e| format!("保存本机设备名称失败：{e}"))?;
                guard.persisted.pending_name_sync = true;
                self.save_persisted(&guard.persisted);
            }
            self.standalone_control.emit_event(json!({
                "type": "mesh_group_changed",
                "group_id": "",
                "reason": "device_renamed",
            }));
            return Ok(MeshRenameDeviceResult {
                node_id: self_node_id,
                name: clean_owned,
                is_self: true,
                synced_to_hub: false,
            });
        }

        let hub = self.active_hub_client().await?;
        let updated = hub
            .patch_device(
                resolved_target,
                &PatchDeviceRequest {
                    name: Some(clean_owned),
                    capabilities: None,
                },
            )
            .await
            .map_err(|e| format!("修改设备名称失败：{e}"))?;
        let effective_name = updated.name.trim().to_owned();
        if let Ok(mut cache) = self.peer_cache.write() {
            if let Some(node) = cache
                .nodes
                .iter_mut()
                .find(|n| n.node_id.eq_ignore_ascii_case(&updated.node_id))
            {
                node.name = effective_name.clone();
            }
        }
        let _ = self.list_nodes().await;
        self.standalone_control.emit_event(json!({
            "type": "mesh_group_changed",
            "group_id": "",
            "reason": "device_renamed",
        }));
        Ok(MeshRenameDeviceResult {
            node_id: updated.node_id,
            name: effective_name,
            is_self: false,
            synced_to_hub: true,
        })
    }

    pub async fn compact_mesh_ips(
        &self,
    ) -> Result<astmora_mesh::proto::CompactMeshIpsResponse, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .compact_mesh_ips()
            .await
            .map_err(|e| format!("连号整理 Mesh IP 失败：{e}"))?;
        let _ = self.list_nodes().await;
        Ok(resp)
    }

    pub async fn list_mesh_groups(&self) -> Result<Vec<MeshGroupView>, String> {
        let hub = self.active_hub_client().await?;
        let mut resp = hub
            .list_mesh_groups()
            .await
            .map_err(|e| format!("查询 Mesh 分组列表失败：{e}"))?;
        let sk = self.local_secret_key().await;
        let self_node_id = self.node_id().await;
        let mut peer_ips: HashMap<EndpointId, Ipv4Addr> = HashMap::new();
        let mut found_self_ip: Option<String> = None;
        let mut found_self_name: Option<String> = None;
        let mut inferred_handle: Option<(String, String)> = None;
        for g in &mut resp.groups {
            Self::unseal_mesh_group_invites_with_key(&sk, g);
            let mut self_account_id: Option<&str> = None;
            for m in &g.members {
                if m.node_id == self_node_id {
                    self_account_id = Some(m.account_id.as_str());
                    if found_self_ip.is_none() {
                        found_self_ip = m.mesh_ip.clone();
                    }
                    if found_self_name.is_none() {
                        let trimmed = m.device_name.trim();
                        if !trimmed.is_empty() {
                            found_self_name = Some(trimmed.to_owned());
                        }
                    }
                } else if let (Ok(ep), Some(Ok(ip))) = (
                    m.node_id.parse::<EndpointId>(),
                    m.mesh_ip.as_deref().map(str::parse::<Ipv4Addr>),
                ) {
                    peer_ips.insert(ep, ip);
                }
            }
            if inferred_handle.is_none()
                && g.is_account_default
                && !g.owner_account_id.is_empty()
                && self_account_id == Some(g.owner_account_id.as_str())
            {
                if let Some(handle) =
                    super::lifecycle::extract_handle_from_account_group_name(&g.name)
                {
                    inferred_handle = Some((g.owner_account_id.clone(), handle));
                }
            }
        }
        if let Some((acc_id, handle)) = inferred_handle {
            let mut guard = self.inner.lock().await;
            let needs_backfill = guard.persisted.anonymous
                || guard
                    .persisted
                    .account_handle
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty();
            if needs_backfill {
                guard.persisted.account_id = Some(acc_id);
                guard.persisted.account_handle = Some(handle);
                guard.persisted.anonymous = false;
                self.save_persisted(&guard.persisted);
            }
        }
        if let Some(name) = found_self_name {
            self.sync_self_name_from_hub(&name).await;
        }
        let mut self_ip_changed = false;
        if let Some(ip) = found_self_ip {
            self_ip_changed = self.record_self_mesh_ip(ip).await;
        }
        let tun_running = self.tun.lock().await.is_some();
        if self_ip_changed && tun_running {
            let _ = Box::pin(self.start_tun_internal()).await;
        }
        if !peer_ips.is_empty() {
            let entries: Vec<(EndpointId, Ipv4Addr)> = peer_ips.into_iter().collect();
            if let Some(handle) = self.tun.lock().await.as_ref() {
                handle.update_peers(&entries).await;
            }
        }
        Ok(resp.groups)
    }

    pub async fn create_mesh_group(
        &self,
        req: CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .create_mesh_group(&req)
            .await
            .map_err(|e| format!("创建 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        self.refresh_mesh_auth_and_nodes().await;
        Ok(group)
    }

    pub async fn get_mesh_group(&self, group_id: &str) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .get_mesh_group(group_id)
            .await
            .map_err(|e| format!("获取 Mesh 分组详情失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        Ok(group)
    }

    pub async fn update_mesh_group(
        &self,
        group_id: &str,
        req: UpdateMeshGroupRequest,
    ) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .update_mesh_group(group_id, &req)
            .await
            .map_err(|e| format!("更新 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        Ok(group)
    }

    pub async fn delete_mesh_group(&self, group_id: &str) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.delete_mesh_group(group_id)
            .await
            .map_err(|e| format!("解散 Mesh 分组失败：{e}"))?;
        self.refresh_mesh_auth_and_nodes().await;
        Ok(())
    }

    pub async fn create_mesh_group_invite(
        &self,
        group_id: &str,
        req: CreateMeshGroupInviteRequest,
    ) -> Result<MeshGroupInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .create_mesh_group_invite(group_id, &req)
            .await
            .map_err(|e| format!("生成 Mesh 分组邀请码失败：{e}"))?;
        if inv.code.is_none() {
            if let Some(ref sealed) = inv.code_sealed {
                let sk = self.local_secret_key().await;
                let aad = format!("mesh_group_invite:{group_id}");
                if let Ok(plain) = unseal_for_node(&sk, aad.as_bytes(), sealed) {
                    if let Ok(code_str) = String::from_utf8(plain) {
                        inv.code = Some(code_str);
                    }
                }
            }
        }
        Ok(inv)
    }

    pub async fn revoke_mesh_group_invite(
        &self,
        group_id: &str,
        invite_id: &str,
    ) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.revoke_mesh_group_invite(group_id, invite_id)
            .await
            .map_err(|e| format!("撤销分组邀请码失败：{e}"))
    }

    pub async fn join_mesh_group(&self, code_or_uri: &str) -> Result<MeshGroupView, String> {
        let (code, hub_opt) = parse_mesh_group_join_input(code_or_uri)?;
        if let Some(hub_url) = hub_opt {
            validate_mesh_hub_url(&hub_url)?;
        }
        let hub = self
            .active_hub_client()
            .await
            .map_err(|_| "请先登录或注册账号后再加入 Mesh 分组".to_owned())?;
        let mut group = hub
            .join_mesh_group(&code)
            .await
            .map_err(|e| format!("加入 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        self.refresh_mesh_auth_and_nodes().await;
        Ok(group)
    }

    pub async fn active_hub_url(&self) -> String {
        let status = self.status_view().await;
        status.hub_url
    }

    pub async fn update_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
    ) -> Result<MeshGroupMemberView, String> {
        let hub = self.active_hub_client().await?;
        hub.update_mesh_group_member(group_id, node_id, role)
            .await
            .map_err(|e| format!("更新分组成员角色失败：{e}"))
    }

    pub async fn remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.remove_mesh_group_member(group_id, node_id)
            .await
            .map_err(|e| format!("移除分组成员失败：{e}"))?;
        self.refresh_mesh_auth_and_nodes().await;
        Ok(())
    }


    pub async fn create_pair_invite(
        &self,
        scopes: Vec<String>,
        ttl_secs: Option<u64>,
        mode: PairInviteMode,
    ) -> Result<MeshPairInviteView, String> {
        let hub = self.active_hub_client().await?;
        let scopes = if scopes.is_empty() {
            if mode == PairInviteMode::SameOwner {
                vec![
                    SCOPE_WORKBENCH.to_owned(),
                    SCOPE_XFER.to_owned(),
                    SCOPE_GROUP.to_owned(),
                ]
            } else {
                vec![SCOPE_WORKBENCH.to_owned(), SCOPE_XFER.to_owned()]
            }
        } else {
            scopes
        };
        let created = hub
            .create_pair_invite(&CreatePairInviteRequest {
                scopes,
                ttl_secs,
                mode,
            })
            .await
            .map_err(|e| format!("生成 Mesh 配对码失败：{e}"))?;
        let qr =
            QrCode::new(created.pair_uri.as_bytes()).map_err(|e| format!("生成二维码失败：{e}"))?;
        let qr_svg = qr
            .render::<svg::Color<'_>>()
            .min_dimensions(220, 220)
            .dark_color(svg::Color("#111827"))
            .light_color(svg::Color("#ffffff"))
            .build();
        let qr_ascii = qr
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build();

        Ok(MeshPairInviteView {
            code: created.code,
            expires_at: created.expires_at,
            scopes: created.scopes,
            mode: created.mode,
            pair_uri: created.pair_uri,
            qr_svg,
            qr_ascii,
        })
    }

    pub async fn redeem_pair_invite(&self, code_or_uri: &str) -> Result<PeerGrantView, String> {
        let trimmed = code_or_uri.trim();
        let code = if trimmed.starts_with(astmora_mesh::proto::MESH_PAIR_SCHEME) {
            let parsed = MeshPairUri::parse(trimmed).map_err(|e| e.to_string())?;
            validate_mesh_hub_url(&parsed.hub_url)?;
            parsed.code
        } else {
            trimmed.to_owned()
        };
        let hub = self
            .active_hub_client()
            .await
            .map_err(|_| "请先登录或注册账号后再兑换 Mesh 配对码".to_owned())?;
        let grant = hub
            .redeem_pair_invite(&code)
            .await
            .map_err(|e| format!("兑换 Mesh 配对码失败：{e}"))?;
        {
            let mut guard = self.inner.lock().await;
            if grant.mode == PairInviteMode::SameOwner {
                guard.persisted.account_id = Some(grant.owner_account_id.clone());
                self.save_persisted(&guard.persisted);
            }
        }
        if let Some(node) = self.active_node().await {
            let _ = node.sync_authorizations().await;
        }
        Ok(grant)
    }

    pub async fn list_grants(&self) -> Result<Vec<PeerGrantView>, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .list_grants()
            .await
            .map_err(|e| format!("读取 Mesh 授权列表失败：{e}"))?;
        Ok(resp.grants)
    }

    pub async fn revoke_grant(&self, grant_id: &str) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.revoke_grant(grant_id)
            .await
            .map_err(|e| format!("吊销 Mesh 授权失败：{e}"))?;
        if let Some(node) = self.active_node().await {
            let _ = node.sync_authorizations().await;
        }
        Ok(())
    }

}

pub const MESH_GROUP_URI_SCHEME: &str = "astmora://mesh-group?";

/// Parse either a bare `MG-...` fixed invite code or a scanned QR deep-link
/// `astmora://mesh-group?code=MG-...&hub=http%3A%2F%2F...` into `(normalized_code, optional_hub_url)`.
pub fn parse_mesh_group_join_input(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入分组邀请码或扫描分组二维码".to_owned());
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with(MESH_GROUP_URI_SCHEME) {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| format!("无法解析分组二维码链接：{e}"))?;
        let mut code: Option<String> = None;
        let mut hub: Option<String> = None;
        for (k, v) in parsed.query_pairs() {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "code" | "invite" => code = Some(val.to_ascii_uppercase()),
                "hub" | "hub_url" => hub = Some(val.trim_end_matches('/').to_owned()),
                _ => {}
            }
        }
        let clean_code = code.ok_or_else(|| "分组二维码中缺少邀请码参数".to_owned())?;
        return Ok((clean_code, hub));
    }
    Ok((trimmed.to_ascii_uppercase(), None))
}

/// Build an `astmora://mesh-group?code=...&hub=...` deep-link URI and crisp SVG QR code
/// for an account Mesh group's fixed invite code.
pub fn build_mesh_group_invite_qr(hub_url: &str, code: &str) -> Option<(String, String)> {
    let clean_code = code.trim().to_ascii_uppercase();
    if clean_code.is_empty() {
        return None;
    }
    let mut uri = reqwest::Url::parse("astmora://mesh-group").ok()?;
    {
        let mut pairs = uri.query_pairs_mut();
        pairs.append_pair("code", &clean_code);
        let clean_hub = hub_url.trim().trim_end_matches('/');
        if !clean_hub.is_empty() {
            pairs.append_pair("hub", clean_hub);
        }
    }
    let invite_uri = uri.to_string();
    let qr = QrCode::new(invite_uri.as_bytes()).ok()?;
    let qr_svg = qr
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111827"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some((invite_uri, qr_svg))
}

