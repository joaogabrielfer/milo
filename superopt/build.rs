/// Where the other project is, unless `ISONET_JEPA` says otherwise: next to the main checkout.
fn main() {
    let found = std::env::var("ISONET_JEPA").unwrap_or_else(|_| format!("{}/personal/programming/projects/ast-jepa", std::env::var("HOME").unwrap_or_default()));
    println!("cargo:rustc-env=ISONET_JEPA={found}");
    println!("cargo:rerun-if-env-changed=ISONET_JEPA");
}
