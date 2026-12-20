//! Observe the source address chosen for the current desktop peer. A VPN or
//! second NIC can change unrelated routes without affecting this stream.
use super::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};

fn source_for(peer: SocketAddr) -> std::io::Result<SocketAddr> {
    let any = if peer.is_ipv4() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    };
    // UDP connect selects a local route without sending a datagram. Leave
    // the media socket unconnected so its live port and receive path survive.
    let sock = UdpSocket::bind((any, 0))?;
    sock.connect(peer)?;
    let mut local = sock.local_addr()?;
    local.set_port(0);
    Ok(local)
}

#[derive(Default)]
struct Route {
    last: Option<(SocketAddr, SocketAddr)>,
}

impl Route {
    fn changed(&mut self, peer: SocketAddr, local: SocketAddr) -> bool {
        self.last
            .replace((peer, local))
            .is_some_and(|(old_peer, old_local)| peer == old_peer && local != old_local)
    }
}

pub(super) async fn watch_direct(
    target: Arc<RwLock<ClientUdpTarget>>,
    changed: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut route = Route::default();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => return,
            _ = tick.tick() => {}
        }
        let peer = {
            let cur = target.read().unwrap();
            if cur.relay_ticket.is_some() {
                return;
            }
            cur.dest
        };
        // A transient lookup failure is not evidence of a new route.
        if let Ok(local) = source_for(peer)
            && route.changed(peer, local)
            && target.read().unwrap().dest == peer
        {
            changed.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_source_changes_to_the_same_peer_wake_the_session() {
        let mut route = Route::default();
        let peer = "127.0.0.1:48990".parse().unwrap();
        let other = "127.0.0.1:49990".parse().unwrap();
        let local = source_for(peer).unwrap();
        assert_eq!(local.port(), 0);
        assert!(!route.changed(peer, local));
        assert!(!route.changed(peer, source_for(peer).unwrap()));
        let alternate = "192.168.1.2:0".parse().unwrap();
        assert!(route.changed(peer, alternate));
        assert!(!route.changed(peer, alternate));
        assert!(!route.changed(other, local));
    }

    #[tokio::test]
    async fn route_watch_is_silent_stops_with_session_and_skips_tunnels() {
        use tokio::time::timeout;
        let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let target = Arc::new(RwLock::new(ClientUdpTarget {
            dest: peer.local_addr().unwrap(),
            sock: sock.clone(),
            relay_ticket: None,
        }));
        let changed = Arc::new(Notify::new());
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(watch_direct(target.clone(), changed.clone(), shutdown));
        let mut buf = [0u8; 1];
        tokio::select! {
            _ = changed.notified() => panic!("stable route requested a new socket"),
            _ = peer.recv_from(&mut buf) => panic!("route observation sent a datagram"),
            _ = tokio::time::sleep(Duration::from_millis(650)) => {}
        }
        stop.send(true).unwrap();
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(Arc::strong_count(&target), 1);
        assert!(sock.peer_addr().is_err());

        target.write().unwrap().relay_ticket = Some(RelayUdpTicket {
            ticket_id: 7,
            udp_token: [1; 16],
        });
        let (_stop, shutdown) = watch::channel(false);
        timeout(
            Duration::from_secs(1),
            watch_direct(target, changed, shutdown),
        )
        .await
        .expect("a relay tunnel must not start route monitoring");
    }
}
