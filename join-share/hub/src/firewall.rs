//! Firewall rules: macOS `pf` anchor rules and Linux `nftables` ruleset.
//! Pure text, so both backends are testable anywhere.
use crate::peers::Net;

pub const DEFAULT_NFT_TABLE: &str = "join_share";

/// A far PC may only reach the parent listener on the hub address. The `rdr`
/// sends it to the parent on loopback and keeps the far PC's own address
/// (10.77.0.x) as the source, so the parent records the machine at its
/// WireGuard address with no parent code change. Everything else coming in on
/// the interface is dropped (no peer-to-peer); traffic out to peers passes.
/// `parent_port` is the port of JOIN_SHARE_PARENT_URL (9102 by default).
pub fn anchor_rules(iface: &str, net: &Net, parent_port: u16) -> String {
    let hub = net.hub();
    format!(
        "# join-share: generated, do not edit\n\
         rdr pass on {iface} inet proto tcp from any to {hub} port {parent_port} -> 127.0.0.1 port {parent_port}\n\
         block in quick on {iface} all\n\
         pass out quick on {iface} all\n"
    )
}

/// Sanitize an anchor name into a valid nftables table identifier.
pub fn nft_table_name(anchor: &str) -> String {
    let cleaned: String = anchor
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        return DEFAULT_NFT_TABLE.to_string();
    }
    trimmed.to_string()
}

/// Linux `nftables` equivalent of `anchor_rules`:
/// - `dnat` TCP `<hub>:<parent_port>` -> `127.0.0.1:<parent_port>` without masquerading
///   spoke source IPs (`10.77.0.x` stays intact for the parent).
/// - Drops spoke-to-spoke traffic in `forward` and all other ingress on `iface` in `input`.
pub fn nft_rules(table: &str, iface: &str, net: &Net, parent_port: u16) -> String {
    let hub = net.hub();
    let table_id = nft_table_name(table);
    format!(
        "# join-share: generated, do not edit\n\
         table ip {table_id}\n\
         delete table ip {table_id}\n\
         table ip {table_id} {{\n\
             chain prerouting {{\n\
                 type nat hook prerouting priority dstnat; policy accept;\n\
                 iifname \"{iface}\" ip daddr {hub} tcp dport {parent_port} dnat to 127.0.0.1:{parent_port}\n\
             }}\n\
             chain input {{\n\
                 type filter hook input priority filter; policy accept;\n\
                 iifname \"{iface}\" ip daddr 127.0.0.1 tcp dport {parent_port} accept\n\
                 iifname \"{iface}\" ip daddr {hub} tcp dport {parent_port} accept\n\
                 iifname \"{iface}\" ct state established,related accept\n\
                 iifname \"{iface}\" drop\n\
             }}\n\
             chain forward {{\n\
                 type filter hook forward priority filter; policy accept;\n\
                 iifname \"{iface}\" drop\n\
             }}\n\
         }}\n"
    )
}

/// Idempotent `nft -f -` script to remove the join-share table on unload.
pub fn nft_unload_rules(table: &str) -> String {
    let table_id = nft_table_name(table);
    format!("table ip {table_id}\ndelete table ip {table_id}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> String {
        anchor_rules("utun7", &Net::parse("10.77.0.0/24").unwrap(), 9102)
    }

    #[test]
    fn redirects_only_the_parent_port_to_loopback() {
        assert!(rules().contains("rdr pass on utun7 inet proto tcp from any to 10.77.0.1 port 9102 -> 127.0.0.1 port 9102"));
        assert_eq!(rules().matches("rdr ").count(), 1);
    }

    #[test]
    fn blocks_everything_else_in_and_passes_out() {
        let text = rules();
        assert!(text.contains("block in quick on utun7 all\n"));
        assert!(text.contains("pass out quick on utun7 all\n"));
        assert_eq!(text.lines().count(), 4);
    }

    #[test]
    fn uses_the_given_hub_address() {
        let text = anchor_rules("utun3", &Net::parse("10.88.0.0/24").unwrap(), 9192);
        assert!(text.contains("to 10.88.0.1 port 9192 -> 127.0.0.1 port 9192"));
    }

    #[test]
    fn nft_rules_dnat_without_masquerade_and_drop_spoke_to_spoke() {
        let net = Net::parse("10.77.0.0/24").unwrap();
        let text = nft_rules("com.metaservice.join", "wg-ms", &net, 9102);
        assert!(text.contains("table ip com_metaservice_join"));
        assert!(text.contains("delete table ip com_metaservice_join"));
        assert!(text.contains("iifname \"wg-ms\" ip daddr 10.77.0.1 tcp dport 9102 dnat to 127.0.0.1:9102"));
        assert!(!text.contains("masquerade"), "must not masquerade spoke source IPs");
        assert!(!text.contains("snat"), "must not snat spoke source IPs");
        assert!(text.contains("chain forward {\ntype filter hook forward priority filter; policy accept;\niifname \"wg-ms\" drop\n}"));
        assert!(text.contains("iifname \"wg-ms\" drop\n}\nchain forward"));
    }

    #[test]
    fn nft_table_name_sanitizes_and_defaults() {
        assert_eq!(nft_table_name("com.metaservice/join"), "com_metaservice_join");
        assert_eq!(nft_table_name("///"), DEFAULT_NFT_TABLE);
    }

    #[test]
    fn nft_unload_deletes_table() {
        let unload = nft_unload_rules("com.metaservice.join");
        assert_eq!(unload, "table ip com_metaservice_join\ndelete table ip com_metaservice_join\n");
    }
}
