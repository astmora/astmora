//! Thin compatibility wrapper delegating Android `VpnService` L3 Mesh + `smoltcp` smart-exit +
//! anti-pollution Split DNS to the shared implementation in `astmora_mesh::exit_stack`.

use std::{
    net::Ipv4Addr,
    sync::{Arc, RwLock as StdRwLock},
};

use astmora_mesh::{
    start_exit_stack_with_raw_fd, EndpointId, ExitProxyRouter, ExitStackOptions, MeshNode,
    TrafficCounters, TunError,
};

pub use astmora_mesh::exit_stack::{
    extract_http_host, extract_tls_sni, is_domestic_cn_domain, ExitStackHandle as VpnStackHandle,
};

#[cfg(unix)]
pub unsafe fn start_vpn_stack_with_raw_fd(
    node: Arc<MeshNode>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    self_ip: Ipv4Addr,
    raw_fd: std::os::fd::RawFd,
    interface_name: String,
    mtu: u16,
    initial_peers: &[(EndpointId, Ipv4Addr)],
    traffic_counters: Option<Arc<TrafficCounters>>,
) -> Result<VpnStackHandle, TunError> {
    start_exit_stack_with_raw_fd(
        node,
        exit_router,
        self_ip,
        raw_fd,
        interface_name,
        mtu,
        initial_peers,
        ExitStackOptions {
            bypass_socket_mark: None,
            traffic_counters,
            dns_resolver: None,
        },
    )
}
