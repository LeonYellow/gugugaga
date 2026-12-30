//! Embeds Windows application icon, version metadata, and PerMonitorV2/UTF-8 manifest.

fn main() {
    #[cfg(windows)]
    embed_windows_resources();
}

#[cfg(windows)]
fn embed_windows_resources() {
    use std::path::PathBuf;

    println!("cargo:rerun-if-changed=../../resources/icon.png");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
    let icon_png = PathBuf::from("../../resources/icon.png");
    let ico_path = out_dir.join("icon.ico");

    if let Ok(png_bytes) = std::fs::read(&icon_png) {
        // Windows Vista+ ICO supports embedding raw 256x256 PNG directly inside the 22-byte header.
        let mut ico = Vec::with_capacity(22 + png_bytes.len());
        ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
        ico.extend_from_slice(&1u16.to_le_bytes()); // count = 1
        ico.push(0); // width = 256
        ico.push(0); // height = 256
        ico.push(0); // color palette
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
        ico.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes()); // data offset
        ico.extend_from_slice(&png_bytes);
        let _ = std::fs::write(&ico_path, ico);
    }

    let mut res = winresource::WindowsResource::new();
    if ico_path.is_file() {
        res.set_icon(&ico_path.to_string_lossy());
    }
    res.set("ProductName", "GuguGaga");
    res.set("FileDescription", "GuguGaga");
    res.set("OriginalFilename", "GuguGaga.exe");
    res.set("InternalName", "GuguGaga");
    res.set_manifest(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <assemblyIdentity version="0.1.2.0" processorArchitecture="*" name="GuguGaga" type="win32"/>
  <description>GuguGaga</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <asmv3:application>
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </asmv3:windowsSettings>
  </asmv3:application>
</assembly>
"#,
    );
    if let Err(err) = res.compile() {
        println!("cargo:warning=winresource failed: {err}");
    }
}
