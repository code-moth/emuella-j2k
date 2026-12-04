// SPDX-License-Identifier: Apache-2.0
//! Builds `tests/c/capi_test.c` (and `tests/c/header_check.cpp`) against the shared library
//! and runs them. Where no working C (or C++) compiler is found, the test says so and passes:
//! the Rust tests cover the same calls.

use std::path::{Path, PathBuf};
use std::process::Command;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The folder holding the shared library cargo built beside this test (`target/<profile>`).
fn library_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("the test's path");
    // target/<profile>/deps/<test> -> target/<profile>
    exe.parent()
        .and_then(Path::parent)
        .expect("the profile folder")
        .to_path_buf()
}

/// The shared library's file to link against, and the file to run with, where cargo made
/// them: (link, runtime).
fn library_files(dir: &Path, msvc: bool) -> Option<(PathBuf, PathBuf)> {
    let name = "emuella_j2k_capi_engine";
    let candidates: Vec<(PathBuf, PathBuf)> = if cfg!(windows) {
        let dll = dir.join(format!("{name}.dll"));
        if msvc {
            vec![(dir.join(format!("{name}.dll.lib")), dll)]
        } else {
            vec![(dir.join(format!("lib{name}.dll.a")), dll)]
        }
    } else if cfg!(target_os = "macos") {
        let lib = dir.join(format!("lib{name}.dylib"));
        vec![(lib.clone(), lib)]
    } else {
        let lib = dir.join(format!("lib{name}.so"));
        vec![(lib.clone(), lib)]
    };
    candidates
        .into_iter()
        .find(|(link, run)| link.exists() && run.exists())
}

fn compiler(cpp: bool) -> Option<cc::Tool> {
    let target = env!("EJ2K_CAPI_TARGET");
    if target.is_empty() {
        return None;
    }
    cc::Build::new()
        .cpp(cpp)
        .target(target)
        .host(target)
        .opt_level(0)
        .debug(false)
        .cargo_metadata(false)
        .cargo_warnings(false)
        .try_get_compiler()
        .ok()
}

/// Compile and link `sources` into `exe`; the command's output where it fails.
fn build(
    tool: &cc::Tool,
    sources: &[&Path],
    exe: &Path,
    link: &Path,
    std: Option<&str>,
) -> Result<(), String> {
    let mut cmd = tool.to_command();
    let include = manifest().join("include");
    let objects = exe.parent().expect("the output folder");
    if tool.is_like_msvc() {
        cmd.arg("/nologo")
            .arg("/W3")
            .arg("/WX")
            .arg("/I")
            .arg(&include);
        cmd.arg(format!("/Fo{}\\", objects.display()));
        cmd.args(sources).arg(format!("/Fe{}", exe.display()));
        cmd.arg("/link").arg(link);
    } else {
        cmd.arg("-Wall")
            .arg("-Wextra")
            .arg("-Werror")
            .arg("-I")
            .arg(&include);
        if let Some(std) = std {
            cmd.arg(format!("-std={std}")).arg("-pedantic");
        }
        cmd.args(sources).arg("-o").arg(exe);
        let dir = link.parent().expect("the library's folder");
        cmd.arg("-L").arg(dir).arg("-lemuella_j2k_capi_engine");
        if !cfg!(windows) {
            cmd.arg(format!("-Wl,-rpath,{}", dir.display()));
            cmd.arg("-lm");
        }
    }
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{cmd:?}\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Whether `tool` builds and links a trivial program at all: where it does not, the
/// machine lacks a working toolchain, which is no failure of the library.
fn works(tool: &cc::Tool, dir: &Path, cpp: bool) -> bool {
    let src = dir.join(if cpp { "probe.cpp" } else { "probe.c" });
    std::fs::write(&src, "int main(void) { return 0; }\n").expect("writing the probe");
    let exe = dir
        .join(if cpp { "probe_cpp" } else { "probe_c" })
        .with_extension(std::env::consts::EXE_EXTENSION);
    let mut cmd = tool.to_command();
    if tool.is_like_msvc() {
        cmd.arg("/nologo")
            .arg(format!("/Fo{}\\", dir.display()))
            .arg(&src)
            .arg(format!("/Fe{}", exe.display()));
    } else {
        cmd.arg(&src).arg("-o").arg(&exe);
    }
    cmd.output().is_ok_and(|o| o.status.success())
}

fn run(name: &str, source: &str, cpp: bool, std: Option<&str>, args: &[usize]) {
    let Some(tool) = compiler(cpp) else {
        eprintln!(
            "skipped {name}: no {} compiler found",
            if cpp { "C++" } else { "C" }
        );
        return;
    };
    let dir = library_dir();
    let Some((link, runtime)) = library_files(&dir, tool.is_like_msvc()) else {
        eprintln!("skipped {name}: no shared library in {}", dir.display());
        return;
    };
    let work = dir.join("capi-c-test").join(name);
    std::fs::create_dir_all(&work).expect("a work folder");
    if !works(&tool, &work, cpp) {
        eprintln!(
            "skipped {name}: {:?} cannot build a trivial program",
            tool.path()
        );
        return;
    }
    let exe = work
        .join(name)
        .with_extension(std::env::consts::EXE_EXTENSION);
    let src = manifest().join("tests").join("c").join(source);
    if let Err(log) = build(&tool, &[&src], &exe, &link, std) {
        panic!("{name} does not build:\n{log}");
    }
    if cfg!(windows) {
        // The program finds the DLL beside itself.
        let name = runtime.file_name().expect("the DLL's name");
        std::fs::copy(&runtime, work.join(name)).expect("copying the DLL");
    }
    let out = Command::new(&exe)
        .args(args.iter().map(usize::to_string))
        .output()
        .expect("running the program");
    print!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(
        out.status.success(),
        "{name} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn c_program() {
    use emuella_j2k_capi_engine::*;
    let sizes = [
        size_of::<ej2k_decode_options>(),
        size_of::<ej2k_encode_options>(),
        size_of::<ej2k_component>(),
        size_of::<ej2k_plane>(),
        size_of::<ej2k_image_info>(),
        size_of::<ej2k_component_info>(),
        size_of::<ej2k_file_info>(),
        size_of::<ej2k_frame_info>(),
        size_of::<ej2k_jpx_registration>(),
        size_of::<ej2k_jpx_layer>(),
        size_of::<ej2k_jpx_instruction>(),
        size_of::<ej2k_jpx_set>(),
        size_of::<ej2k_jpx_group>(),
        size_of::<ej2k_jpx_extension>(),
        size_of::<ej2k_jpx_options>(),
    ];
    run("capi_test", "capi_test.c", false, Some("c89"), &sizes);
}

#[test]
fn cpp_header() {
    run("header_check", "header_check.cpp", true, None, &[]);
}
