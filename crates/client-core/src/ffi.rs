/// UniFFI cross-language boundary facade reserved for Android (`apps/android`) in Phase 4.
///
/// Keeping all FFI-safe DTOs isolated here ensures `client-core` stays pure, idiomatic Rust
/// while allowing `cargo-ndk` + `uniffi` to export clean Kotlin bindings directly.
#[derive(Debug, Clone)]
pub struct FfiClientSummary {
    pub protocol_version: u8,
    pub supports_aec3: bool,
    pub supports_lazy_clipboard: bool,
}

pub fn client_core_summary() -> FfiClientSummary {
    FfiClientSummary {
        protocol_version: prismlink_protocol::PROTOCOL_VERSION,
        supports_aec3: true,
        supports_lazy_clipboard: true,
    }
}
