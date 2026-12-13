//! Password checks over TLS and short-lived credentials for UDP admission.

use std::{collections::HashMap, io, net::{IpAddr, SocketAddr}, sync::Mutex, time::{Duration, Instant}};

const TICKET_LIFETIME: Duration = Duration::from_secs(900);
const MAX_TICKETS: usize = 1024;

struct Ticket {
    ip: IpAddr,
    claimed: Option<SocketAddr>,
    expires: Instant,
}

pub struct JoinAuth {
    password: String,
    tickets: Mutex<HashMap<String, Ticket>>,
}

impl JoinAuth {
    pub fn new(password: &str) -> Self {
        Self { password: vimp_proto::mapping::password_header(password), tickets: Mutex::default() }
    }

    pub fn accepts_password(&self, encoded: Option<&str>) -> bool {
        encoded.is_some_and(|p| constant_time_eq::constant_time_eq(self.password.as_bytes(), p.as_bytes()))
    }

    pub fn issue(&self, ip: IpAddr, now: Instant) -> io::Result<String> {
        let mut tickets = self.tickets.lock().map_err(|_| io::Error::other("ticket store unavailable"))?;
        tickets.retain(|_, ticket| ticket.expires > now);
        if tickets.len() >= MAX_TICKETS {
            return Err(io::Error::other("too many pending tickets"));
        }
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
        let key = vimp_proto::mapping::hex(&random);
        tickets.insert(key.clone(), Ticket { ip, claimed: None, expires: now + TICKET_LIFETIME });
        Ok(key)
    }

    /// The first UDP HELLO claims the ticket for that socket. Retries on that socket can reuse it.
    pub fn claim(&self, key: Option<&str>, peer: SocketAddr, now: Instant) -> bool {
        let Some(key) = key.filter(|key| key.len() == 64) else { return false };
        let Ok(mut tickets) = self.tickets.lock() else { return false };
        let Some(ticket) = tickets.get_mut(key) else { return false };
        if ticket.expires <= now || ticket.ip != peer.ip() || ticket.claimed.is_some_and(|claimed| claimed != peer) {
            return false;
        }
        ticket.claimed = Some(peer);
        ticket.expires = now + TICKET_LIFETIME;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_have_an_expiry_and_are_bound_to_the_first_udp_socket() {
        let auth = JoinAuth::new("example password");
        let now = Instant::now();
        let player = "127.0.0.1:1024".parse::<SocketAddr>().unwrap();
        let ticket = auth.issue(player.ip(), now).unwrap();
        assert!(auth.accepts_password(Some(&vimp_proto::mapping::password_header("example password"))));
        assert!(!auth.accepts_password(Some(&vimp_proto::mapping::password_header("wrong"))));
        assert!(!auth.claim(Some("example password"), player, now));
        assert!(!auth.claim(Some(&ticket), "127.0.0.2:1024".parse().unwrap(), now));
        assert!(auth.claim(Some(&ticket), player, now));
        assert!(auth.claim(Some(&ticket), player, now));
        assert!(!auth.claim(Some(&ticket), "127.0.0.1:1025".parse().unwrap(), now));
        assert!(!auth.claim(Some(&ticket), player, now + TICKET_LIFETIME));
    }
}
