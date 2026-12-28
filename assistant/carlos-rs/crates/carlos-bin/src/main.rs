//! Binario mínimo de referencia del paquete `carlos-bin` (imprime la versión de `carlos-rs`).
//! Los ejecutables reales de uso diario viven en `carlos_ctl.rs` (`carlos-ctl`) y `carlosd.rs` (`carlosd`).

fn main() {
    println!("carlos-rs {}", env!("CARGO_PKG_VERSION"));
}
