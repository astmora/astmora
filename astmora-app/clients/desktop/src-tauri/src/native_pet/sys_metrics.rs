//! Lightweight 1Hz host system metrics (RAM %, CPU %, physical NIC RX/TX speed)
//! for the Astmora desktop robot's hover telemetry dock.

use std::time::Instant;

use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct SystemMetrics {
    pub mem_percent: u8,
    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub cpu_percent: u8,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
}

#[derive(Default)]
pub struct SystemMetricsSampler {
    prev_cpu: Option<(u64, u64)>,
    prev_net: Option<(u64, u64, Instant)>,
    latest: SystemMetrics,
}

impl SystemMetricsSampler {
    pub fn new() -> Self {
        let mut s = Self::default();
        s.sample();
        s
    }

    pub fn latest(&self) -> SystemMetrics {
        self.latest
    }

    pub fn sample(&mut self) -> SystemMetrics {
        #[cfg(target_os = "linux")]
        {
            if let Ok(raw) = std::fs::read_to_string("/proc/meminfo") {
                if let Some((pct, used_gb, total_gb)) = parse_linux_meminfo(&raw) {
                    self.latest.mem_percent = pct;
                    self.latest.mem_used_gb = used_gb;
                    self.latest.mem_total_gb = total_gb;
                }
            }
            if let Ok(raw) = std::fs::read_to_string("/proc/stat") {
                if let Some((idle, total)) = parse_linux_cpu_stat(&raw) {
                    if let Some((p_idle, p_total)) = self.prev_cpu {
                        let d_total = total.saturating_sub(p_total);
                        let d_idle = idle.saturating_sub(p_idle);
                        if d_total > 0 {
                            let busy = d_total.saturating_sub(d_idle) as f64 / d_total as f64;
                            self.latest.cpu_percent = (busy * 100.0).round().clamp(0.0, 100.0) as u8;
                        }
                    }
                    self.prev_cpu = Some((idle, total));
                }
            }
            if let Ok(raw) = std::fs::read_to_string("/proc/net/dev") {
                let (rx, tx) = parse_linux_net_dev(&raw);
                let now = Instant::now();
                if let Some((p_rx, p_tx, p_at)) = self.prev_net {
                    let dt = now.duration_since(p_at).as_secs_f64();
                    if dt >= 0.2 {
                        self.latest.rx_bytes_per_sec = rx.saturating_sub(p_rx) as f64 / dt;
                        self.latest.tx_bytes_per_sec = tx.saturating_sub(p_tx) as f64 / dt;
                    }
                }
                self.prev_net = Some((rx, tx, now));
            }
        }
        self.latest
    }
}

/// Formats a byte/sec rate into a crisp `(value, unit)` pair matching compact dock gauges:
/// e.g. `("0", "B/s")`, `("99.7", "K/s")`, `("1.8", "M/s")`.
pub fn format_speed_parts(bytes_per_sec: f64) -> (String, &'static str) {
    let bps = bytes_per_sec.max(0.0);
    if bps < 1024.0 {
        (format!("{:.0}", bps), "B/s")
    } else if bps < 1024.0 * 1024.0 {
        let kb = bps / 1024.0;
        if kb >= 100.0 {
            (format!("{:.0}", kb), "K/s")
        } else {
            (format!("{:.1}", kb), "K/s")
        }
    } else if bps < 1024.0 * 1024.0 * 1024.0 {
        let mb = bps / (1024.0 * 1024.0);
        if mb >= 100.0 {
            (format!("{:.0}", mb), "M/s")
        } else {
            (format!("{:.1}", mb), "M/s")
        }
    } else {
        let gb = bps / (1024.0 * 1024.0 * 1024.0);
        (format!("{:.1}", gb), "G/s")
    }
}

pub fn parse_linux_meminfo(raw: &str) -> Option<(u8, f32, f32)> {
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;
    let mut buffers_kb: u64 = 0;
    let mut cached_kb: u64 = 0;

    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let key = parts.next()?;
        let val = parts.next().and_then(|v| v.parse::<u64>().ok())?;
        match key {
            "MemTotal:" => total_kb = Some(val),
            "MemAvailable:" => avail_kb = Some(val),
            "MemFree:" => free_kb = Some(val),
            "Buffers:" => buffers_kb = val,
            "Cached:" => cached_kb = val,
            _ => {}
        }
    }

    let total = total_kb?;
    if total == 0 {
        return None;
    }
    let avail = avail_kb.unwrap_or_else(|| free_kb.unwrap_or(0) + buffers_kb + cached_kb);
    let used = total.saturating_sub(avail);
    let pct = ((used as f64 / total as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8;
    let used_gb = (used as f64 / (1024.0 * 1024.0)) as f32;
    let total_gb = (total as f64 / (1024.0 * 1024.0)) as f32;
    Some((pct, used_gb, total_gb))
}

pub fn parse_linux_cpu_stat(raw: &str) -> Option<(u64, u64)> {
    let line = raw.lines().find(|l| l.starts_with("cpu "))?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|v| v.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3].saturating_add(*nums.get(4).unwrap_or(&0));
    let total: u64 = nums.iter().copied().sum();
    Some((idle, total))
}

fn is_virtual_iface(name: &str) -> bool {
    name == "lo"
        || name.starts_with("astmora")
        || name.starts_with("docker")
        || name.starts_with("veth")
        || name.starts_with("br-")
        || name.starts_with("virbr")
        || name.starts_with("tun")
        || name.starts_with("tap")
        || name.starts_with("wg")
        || name.starts_with("tailscale")
        || name.starts_with("zt")
}

pub fn parse_linux_net_dev(raw: &str) -> (u64, u64) {
    let mut total_rx: u64 = 0;
    let mut total_tx: u64 = 0;
    for line in raw.lines().skip(2) {
        let Some((iface_raw, stats_raw)) = line.split_once(':') else {
            continue;
        };
        let iface = iface_raw.trim();
        if iface.is_empty() || is_virtual_iface(iface) {
            continue;
        }
        let cols: Vec<&str> = stats_raw.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        if let (Ok(rx), Ok(tx)) = (cols[0].parse::<u64>(), cols[8].parse::<u64>()) {
            total_rx = total_rx.saturating_add(rx);
            total_tx = total_tx.saturating_add(tx);
        }
    }
    (total_rx, total_tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_and_skips_virtual_net_interfaces() {
        let mem = "\
MemTotal:       32768000 kB
MemFree:         2000000 kB
MemAvailable:   12768000 kB
";
        let (pct, used_gb, total_gb) = parse_linux_meminfo(mem).unwrap();
        assert_eq!(pct, 61);
        assert!((used_gb - 19.07).abs() < 0.2);
        assert!((total_gb - 31.25).abs() < 0.2);

        let net = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:  999999   100    0    0    0     0          0         0   999999   100    0    0    0     0       0          0
astmora0: 888888  100    0    0    0     0          0         0   888888   100    0    0    0     0       0          0
docker0: 777777   100    0    0    0     0          0         0   777777   100    0    0    0     0       0          0
 wlan0:  120000   100    0    0    0     0          0         0    45000   100    0    0    0     0       0          0
  eth0:   30000    50    0    0    0     0          0         0    15000    50    0    0    0     0       0          0
";
        assert_eq!(parse_linux_net_dev(net), (150_000, 60_000));
    }

    #[test]
    fn formats_network_speed_cleanly() {
        assert_eq!(format_speed_parts(0.0), ("0".into(), "B/s"));
        assert_eq!(format_speed_parts(102_092.8), ("99.7".into(), "K/s"));
        assert_eq!(format_speed_parts(1_887_436.8), ("1.8".into(), "M/s"));
    }
}
