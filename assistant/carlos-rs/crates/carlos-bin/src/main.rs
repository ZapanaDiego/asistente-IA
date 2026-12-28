//! Binario mínimo de versión del paquete `carlos-bin`.
//!
//! Imprime el nombre y la versión de `carlos-rs`; los ejecutables principales viven en `carlos_ctl.rs` y `carlosd.rs`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

fn main() {
    println!("carlos-rs {}", env!("CARGO_PKG_VERSION"));
}
