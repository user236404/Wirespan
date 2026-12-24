// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! What Windows reads from a program's file: its icon, its name and version,
//! and the manifest, which says what it knows about.

use std::path::Path;
use std::process::Command;

/// The sizes of the app icon that are drawings of their own, and 256 for
/// everything larger.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 256];

/// Windows 10 and later, sharp on every screen, UTF-8 for GLib and SQLite,
/// long paths, and message boxes that look like today's.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;

/// Without `windres` the program is built without them, as it is without
/// the GLib tools.
pub fn embed_resources(data_dir: &Path) {
    println!("cargo:rerun-if-changed=build/windows.rs");
    if let Err(error) = try_embed(data_dir) {
        println!("cargo:warning=no icon and version in the program's file: {error}");
    }
}

fn try_embed(data_dir: &Path) -> Result<(), String> {
    let out_dir = std::env::var("OUT_DIR").map_err(|e| e.to_string())?;
    let out_dir = Path::new(&out_dir);
    let write = |name: &str, content: &[u8]| {
        std::fs::write(out_dir.join(name), content).map_err(|e| format!("{name}: {e}"))
    };
    write("wirespan.ico", &icon(data_dir)?)?;
    write("wirespan.manifest", MANIFEST.as_bytes())?;
    write("wirespan.rc", script().as_bytes())?;

    let object = out_dir.join("wirespan-resources.o");
    let status = Command::new("windres")
        .current_dir(out_dir)
        .args(["--codepage=65001", "wirespan.rc", "-O", "coff", "-o"])
        .arg(&object)
        .status()
        .map_err(|e| format!("windres: {e}"))?;
    if !status.success() {
        return Err(format!("windres exited with {status}"));
    }
    println!("cargo:rustc-link-arg-bins={}", object.display());
    Ok(())
}

/// The app icon in Windows' format: a list of the pictures, then the
/// pictures, which may be PNGs.
fn icon(data_dir: &Path) -> Result<Vec<u8>, String> {
    let pictures = ICON_SIZES
        .iter()
        .map(|size| {
            let path = data_dir.join(format!(
                "icons/hicolor/{size}x{size}/apps/io.github.user236404.Wirespan.png"
            ));
            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let count = ICON_SIZES.len();
    let mut file = vec![0, 0, 1, 0];
    file.extend((count as u16).to_le_bytes());
    let mut offset = 6 + 16 * count as u32;
    for (size, picture) in ICON_SIZES.iter().zip(&pictures) {
        // 256 is written as 0.
        let side = (size % 256) as u8;
        file.extend([side, side, 0, 0, 1, 0, 32, 0]);
        file.extend((picture.len() as u32).to_le_bytes());
        file.extend(offset.to_le_bytes());
        offset += picture.len() as u32;
    }
    file.extend(pictures.concat());
    Ok(file)
}

fn script() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let numbers: Vec<&str> = version.split(['.', '-', '+']).take(3).collect();
    let numbers = numbers.join(",");
    format!(
        r#"1 ICON "wirespan.ico"
1 24 "wirespan.manifest"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Wirespan"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "wirespan"
      VALUE "LegalCopyright", "MIT License"
      VALUE "OriginalFilename", "wirespan.exe"
      VALUE "ProductName", "Wirespan"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
