//! Embeds the application icon and file details into the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/brand/retrace.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../assets/brand/retrace.ico")
            .set("ProductName", "Retrace")
            .set("FileDescription", "Retrace recording engine");
        if let Err(err) = resource.compile() {
            println!("cargo:warning=could not embed the application icon: {err}");
        }
    }
}
