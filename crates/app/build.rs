use std::fs;
use std::path::Path;

fn main() {
    let version_path = Path::new("../../VERSION");
    println!("cargo:rerun-if-changed={}", version_path.display());
    println!("cargo:rerun-if-env-changed=YUTATE_VERSION_OVERRIDE");

    let raw = std::env::var("YUTATE_VERSION_OVERRIDE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            fs::read_to_string(version_path).expect("failed to read workspace VERSION file")
        });
    let version = raw.trim();
    let parts: Vec<u16> = version
        .split('.')
        .map(|p| {
            p.parse::<u16>().unwrap_or_else(|e| {
                panic!("invalid numeric part '{p}' in VERSION '{version}': {e}")
            })
        })
        .collect();
    assert_eq!(
        parts.len(),
        4,
        "VERSION must have 4 numeric parts (yy.mm.dd.vv), got '{version}'"
    );

    println!("cargo:rustc-env=YUTATE_VERSION={version}");

    let packed = ((parts[0] as u64) << 48)
        | ((parts[1] as u64) << 32)
        | ((parts[2] as u64) << 16)
        | (parts[3] as u64);

    let mut res = winresource::WindowsResource::new();
    res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
    res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    res.set("FileVersion", version);
    res.set("ProductVersion", version);
    res.set("ProductName", "Yutate");
    res.set("FileDescription", "Yutate");
    res.set("OriginalFilename", "yutate.exe");
    res.compile()
        .expect("failed to compile VERSIONINFO resource");
}
