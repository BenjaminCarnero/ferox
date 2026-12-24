fn main() {
    println!("cargo:rerun-if-changed=assets");
    winresource::WindowsResource::new()
        .set_icon("assets/ferox.ico") // recurso 1: también lo usa la ventana
        .set("ProductName", "FEROX")
        .set("FileDescription", "FEROX")
        .compile()
        .expect("no se pudo incrustar el icono");
}
