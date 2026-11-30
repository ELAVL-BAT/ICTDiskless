//! DHCP IP pool lease manager for Full DHCP mode (§9.2.5).

use chrono::{DateTime, Duration, Utc};
use ictd_common::Mac;
use ictd_db::Database;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const TENTATIVE_TTL: StdDuration = StdDuration::from_secs(60);
const DECLINE_TTL: StdDuration = StdDuration::from_secs(600);

/// Manages IPv4 pool allocations, tentative reservations, and declined addresses.
pub struct LeaseManager {
    db: Arc<Database>,
    tentative: HashMap<Mac, (Ipv4Addr, Instant)>,
    declined: HashMap<Ipv4Addr, Instant>,
}

impl LeaseManager {
    #[must_use]
    pub fn new(db: Arc<Database>) -> Self {
        Self {
            db,
            tentative: HashMap::new(),
            declined: HashMap::new(),
        }
    }

    fn gc(&mut self) {
        let now = Instant::now();
        self.tentative.retain(|_, (_, exp)| *exp > now);
        self.declined.retain(|_, exp| *exp > now);
    }

    /// Selects an IPv4 address for a `DHCPDISCOVER` and places a 60 s tentative reservation.
    pub fn allocate_offer(
        &mut self,
        mac: Mac,
        requested: Option<Ipv4Addr>,
        pool_start: Ipv4Addr,
        pool_end: Ipv4Addr,
        fixed_ip_per_client: bool,
    ) -> Option<Ipv4Addr> {
        self.gc();

        // 1. Registered client fixed IP
        if fixed_ip_per_client {
            if let Ok(Some(client)) = self.db.find_client_by_mac(mac) {
                if let Some(fixed) = client.fixed_ip {
                    self.tentative
                        .insert(mac, (fixed, Instant::now() + TENTATIVE_TTL));
                    return Some(fixed);
                }
            }
        }

        // 2. Existing active lease in DB
        if let Ok(Some(existing)) = self.db.get_lease_by_mac(mac) {
            if !self.declined.contains_key(&existing.ip)
                && in_pool(existing.ip, pool_start, pool_end)
            {
                self.tentative
                    .insert(mac, (existing.ip, Instant::now() + TENTATIVE_TTL));
                return Some(existing.ip);
            }
        }

        // 3. Existing tentative offer
        if let Some((ip, _)) = self.tentative.get(&mac).copied() {
            if !self.declined.contains_key(&ip) {
                return Some(ip);
            }
        }

        let taken = self.taken_ips(mac);

        // 4. Honor requested IP if in pool and free
        if let Some(req) = requested {
            if in_pool(req, pool_start, pool_end) && !taken.contains(&req) {
                self.tentative
                    .insert(mac, (req, Instant::now() + TENTATIVE_TTL));
                return Some(req);
            }
        }

        // 5. Next free address in pool
        let start = u32::from(pool_start);
        let end = u32::from(pool_end);
        for raw in start..=end {
            let candidate = Ipv4Addr::from(raw);
            if !taken.contains(&candidate) {
                self.tentative
                    .insert(mac, (candidate, Instant::now() + TENTATIVE_TTL));
                return Some(candidate);
            }
        }
        None
    }

    /// Commits a `DHCPREQUEST` lease to SQLite if the requested IP is valid for `mac`.
    pub fn commit_request(
        &mut self,
        mac: Mac,
        requested: Ipv4Addr,
        pool_start: Ipv4Addr,
        pool_end: Ipv4Addr,
        lease_seconds: u32,
        fixed_ip_per_client: bool,
    ) -> bool {
        self.gc();
        if self.declined.contains_key(&requested) {
            return false;
        }

        let is_client_fixed = if fixed_ip_per_client {
            self.db
                .find_client_by_mac(mac)
                .ok()
                .flatten()
                .and_then(|c| c.fixed_ip)
                == Some(requested)
        } else {
            false
        };

        if !is_client_fixed && !in_pool(requested, pool_start, pool_end) {
            return false;
        }

        let taken = self.taken_ips(mac);
        if taken.contains(&requested) {
            return false;
        }

        self.tentative.remove(&mac);
        let expires_at = (Utc::now() + Duration::seconds(i64::from(lease_seconds))).to_rfc3339();
        self.db.upsert_lease(mac, requested, &expires_at).is_ok()
    }

    pub fn release(&mut self, mac: Mac) {
        self.tentative.remove(&mac);
        let _ = self.db.delete_lease_by_mac(mac);
    }

    pub fn decline(&mut self, mac: Mac, ip: Ipv4Addr) {
        self.tentative.remove(&mac);
        let _ = self.db.delete_lease_by_mac(mac);
        self.declined.insert(ip, Instant::now() + DECLINE_TTL);
    }

    fn taken_ips(&self, exclude_mac: Mac) -> HashSet<Ipv4Addr> {
        let mut set: HashSet<Ipv4Addr> = self.declined.keys().copied().collect();
        for (m, (ip, _)) in &self.tentative {
            if *m != exclude_mac {
                set.insert(*ip);
            }
        }
        let now = Utc::now();
        if let Ok(leases) = self.db.list_leases() {
            for row in leases {
                if row.mac == exclude_mac {
                    continue;
                }
                let expired = DateTime::parse_from_rfc3339(&row.expires_at)
                    .map(|dt| dt.with_timezone(&Utc) <= now)
                    .unwrap_or(false);
                if !expired {
                    set.insert(row.ip);
                }
            }
        }
        set
    }
}

fn in_pool(ip: Ipv4Addr, start: Ipv4Addr, end: Ipv4Addr) -> bool {
    let raw = u32::from(ip);
    raw >= u32::from(start) && raw <= u32::from(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_commits_and_declines() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let mut mgr = LeaseManager::new(db);
        let m1 = Mac::parse("52-54-00-00-00-01").unwrap();
        let m2 = Mac::parse("52-54-00-00-00-02").unwrap();
        let start = Ipv4Addr::new(172, 30, 1, 100);
        let end = Ipv4Addr::new(172, 30, 1, 102);

        let ip1 = mgr.allocate_offer(m1, None, start, end, true).unwrap();
        assert_eq!(ip1, Ipv4Addr::new(172, 30, 1, 100));
        assert!(mgr.commit_request(m1, ip1, start, end, 3600, true));

        let ip2 = mgr.allocate_offer(m2, None, start, end, true).unwrap();
        assert_eq!(ip2, Ipv4Addr::new(172, 30, 1, 101));

        mgr.decline(m2, ip2);
        let ip2_retry = mgr.allocate_offer(m2, None, start, end, true).unwrap();
        assert_eq!(ip2_retry, Ipv4Addr::new(172, 30, 1, 102));
    }
}
