use std::{env, fs, path::PathBuf, process::Command};

const ICON: &[u8] = include_bytes!("assets/todo.ico");
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const GROUP_ID: u16 = 1;

fn main() {
    println!("cargo:rerun-if-changed=assets/todo.ico");
    println!("cargo:rerun-if-env-changed=CVTRES");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo did not set OUT_DIR"));
    let resource = output.join("todo.res");
    fs::write(&resource, icon_resource(ICON)).expect("Could not write the ToDo icon resource");

    let input = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        resource
    } else {
        // The GNU linker takes a COFF object instead of a compiled .res file.
        let object = output.join("todo-icon.obj");
        let machine = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("x86_64") => "/MACHINE:X64",
            Ok("aarch64") => "/MACHINE:ARM64",
            architecture => panic!("Unsupported Windows resource target: {architecture:?}"),
        };
        let tool = env::var_os("CVTRES").map(PathBuf::from).unwrap_or_else(|| {
            let bundled = env::var_os("SystemRoot")
                .map(PathBuf::from)
                .map(|root| root.join("Microsoft.NET/Framework64/v4.0.30319/cvtres.exe"));
            bundled
                .filter(|path| path.is_file())
                .unwrap_or_else(|| PathBuf::from("llvm-cvtres"))
        });
        let mut output_arg = std::ffi::OsString::from("/OUT:");
        output_arg.push(&object);
        let status = Command::new(&tool)
            .args(["/NOLOGO", machine])
            .arg(output_arg)
            .arg(&resource)
            .status()
            .unwrap_or_else(|error| panic!("Could not run {}: {error}", tool.display()));
        assert!(
            status.success(),
            "Could not convert the ToDo icon to a COFF object"
        );
        object
    };
    println!("cargo:rustc-link-arg-bin=todo={}", input.display());
}

fn icon_resource(ico: &[u8]) -> Vec<u8> {
    assert_eq!(&ico[..4], &[0, 0, 1, 0], "Expected a Windows icon");
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut group = ico[..6].to_vec();
    let mut res = Vec::new();
    // Windows .res files start with an empty resource header.
    record(&mut res, 0, 0, &[]);
    for (index, entry) in ico[6..6 + usize::from(count) * 16]
        .chunks_exact(16)
        .enumerate()
    {
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        let id = (index + 1) as u16;
        record(&mut res, RT_ICON, id, &ico[offset..offset + size]);
        // A group icon uses a resource ID in place of each ICO file offset.
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    record(&mut res, RT_GROUP_ICON, GROUP_ID, &group);
    res
}

fn record(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for ordinal in [kind, id] {
        res.extend_from_slice(&0xffffu16.to_le_bytes());
        res.extend_from_slice(&ordinal.to_le_bytes());
    }
    // Data version, memory flags, language (neutral), version, characteristics.
    res.extend_from_slice(&[0; 16]);
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
