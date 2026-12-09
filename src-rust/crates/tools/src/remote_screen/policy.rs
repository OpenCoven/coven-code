//! Where the remote screen may be: only on the owner's tailnet.
//!
//! VNC does not encrypt the screen or the input, so Tailscale's WireGuard
//! tunnel is the only encryption. The name is resolved once, every address
//! it resolves to must be a Tailscale address, and the connection goes only
//! to those addresses, so a second lookup cannot send it elsewhere. After the
//! connection opens, this machine's end of it must also have a Tailscale
//! address, which shows the route went through the tunnel. None of this
//! verifies the server's identity.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpStream;

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Which addresses the two ends of a connection may have. Production code
/// uses [`RoutePolicy::TAILSCALE`]; tests substitute loopback.
#[derive(Clone, Copy)]
pub(crate) struct RoutePolicy {
    pub(crate) remote: fn(IpAddr) -> bool,
    pub(crate) local: fn(IpAddr) -> bool,
}

impl RoutePolicy {
    pub(crate) const TAILSCALE: Self = Self {
        remote: is_tailscale,
        local: is_tailscale,
    };
}

/// `100.64.0.0/10` or `fd7a:115c:a1e0::/48`, the ranges Tailscale assigns.
pub(crate) fn is_tailscale(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            first == 100 && (64..=127).contains(&second)
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
        }
    }
}

/// Resolves `host` once and returns its addresses if every one passes the
/// policy. An empty or failed lookup is refused.
pub(crate) async fn checked_addresses(
    host: &str,
    port: u16,
    policy: RoutePolicy,
) -> Result<Vec<SocketAddr>, String> {
    let lookup = tokio::time::timeout(LOOKUP_TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| "Looking up the remote screen's address took too long.".to_string())?
        .map_err(|_| {
            "Could not look up the remote screen's address. Check the name and that Tailscale is connected."
                .to_string()
        })?;
    let addresses: Vec<SocketAddr> = lookup.collect();
    if addresses.is_empty() {
        return Err(
            "Could not look up the remote screen's address. Check the name and that Tailscale is connected."
                .to_string(),
        );
    }
    if addresses
        .iter()
        .any(|address| !(policy.remote)(address.ip()))
    {
        return Err(
            "The remote screen's address is not on your tailnet. The computer tool connects to a remote screen only over Tailscale (100.64.0.0/10 or fd7a:115c:a1e0::/48)."
                .to_string(),
        );
    }
    Ok(addresses)
}

/// Connects to the first checked address that answers, then refuses the
/// connection unless this machine's end of it also passes the policy.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    policy: RoutePolicy,
) -> Result<TcpStream, String> {
    let addresses = checked_addresses(host, port, policy).await?;
    for address in addresses {
        let Ok(Ok(stream)) =
            tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await
        else {
            continue;
        };
        let local = stream
            .local_addr()
            .map_err(|_| "Could not read this machine's end of the connection.".to_string())?;
        if !(policy.local)(local.ip()) {
            return Err(
                "The connection to the remote screen did not go through Tailscale. Check that Tailscale is connected on this machine."
                    .to_string(),
            );
        }
        // Small input messages should not wait for Nagle's algorithm.
        let _ = stream.set_nodelay(true);
        return Ok(stream);
    }
    Err(
        "Could not reach the remote screen. Check that Screen Sharing is on and the Mac is awake."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn tailscale_ranges() {
        assert!(is_tailscale(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(is_tailscale(IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254))));
        assert!(!is_tailscale(IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255))));
        assert!(!is_tailscale(IpAddr::V4(Ipv4Addr::new(100, 128, 0, 0))));
        assert!(!is_tailscale(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2))));
        assert!(!is_tailscale(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(is_tailscale("fd7a:115c:a1e0::1".parse::<IpAddr>().unwrap()));
        assert!(!is_tailscale(
            "fd7a:115c:a1e1::1".parse::<IpAddr>().unwrap()
        ));
        assert!(!is_tailscale(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        // An IPv4-mapped IPv6 address is judged as the IPv4 address.
        assert!(is_tailscale(
            "::ffff:100.100.1.1".parse::<IpAddr>().unwrap()
        ));
    }

    #[tokio::test]
    async fn an_address_off_the_tailnet_is_refused_before_connecting() {
        let error = checked_addresses("127.0.0.1", 5900, RoutePolicy::TAILSCALE)
            .await
            .unwrap_err();
        assert!(error.contains("not on your tailnet"), "{error}");
    }

    #[tokio::test]
    async fn an_unresolvable_name_is_refused() {
        let error = checked_addresses("no-such-host.invalid", 5900, RoutePolicy::TAILSCALE)
            .await
            .unwrap_err();
        assert!(error.contains("look up"), "{error}");
    }

    #[tokio::test]
    async fn a_connection_whose_local_end_is_off_the_tailnet_is_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let policy = RoutePolicy {
            remote: |ip| ip.is_loopback(),
            local: is_tailscale,
        };
        let error = connect("127.0.0.1", port, policy).await.unwrap_err();
        assert!(error.contains("did not go through Tailscale"), "{error}");
    }

    #[tokio::test]
    async fn a_checked_connection_opens() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let policy = RoutePolicy {
            remote: |ip| ip.is_loopback(),
            local: |ip| ip.is_loopback(),
        };
        let stream = connect("127.0.0.1", port, policy).await.unwrap();
        assert_eq!(stream.peer_addr().unwrap().port(), port);
    }
}
