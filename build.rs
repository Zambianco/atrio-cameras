//! Põe o ícone no cameras.exe; os atalhos e o Windows o pegam de lá.

fn main() {
    println!("cargo:rerun-if-changed=icone/icone.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("icone/icone.ico").set("ProductName", "Atrio-camera").set("FileDescription", "Atrio-camera");
    res.compile().expect("não consegui pôr o ícone no executável");
}
