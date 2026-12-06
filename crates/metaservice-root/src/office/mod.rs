//! Office router SNMP v2c bandwidth monitoring.

pub mod routes;
pub mod sampler;
pub mod snmp_ber;
pub mod snmp_v2c;
pub mod udp_transport;

pub use routes::router;
pub use sampler::{
    error_phrase, OfficeBandwidthService, OfficeDailyReply, OfficeInterface, OfficeInterfacesReply,
    OfficeSnmpTarget, OfficeState, OfficeTotal, OfficeUsageReply, OfficeWanUsage,
};
pub use snmp_v2c::{counter_delta_bytes, OfficeCounter, SnmpError, SnmpResponse, SnmpValue, VarBind};
