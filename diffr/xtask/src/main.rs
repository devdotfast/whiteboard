//! Repository build and installation tasks.
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn run(command: &mut Command, description: &str) -> Result<()> {
    let status = command.status().with_context(|| description.to_owned())?;
    anyhow::ensure!(status.success(), "{description} failed ({status})");
    Ok(())
}

fn install(root: &Path, with_cli: bool) -> Result<()> {
    let mut args = std::env::args_os().skip(2);
    let destination = match args.next() {
        Some(flag) if flag == "--root" => {
            PathBuf::from(args.next().context("--root needs a directory")?)
        }
        Some(_) => bail!("usage: cargo xtask install[-tui] [--root <directory>]"),
        None => std::env::var_os("CARGO_INSTALL_ROOT")
            .or_else(|| std::env::var_os("CARGO_HOME"))
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .map(|home| PathBuf::from(home).join(".cargo"))
            })
            .context("Cannot determine install directory; pass --root <directory>")?,
    };
    anyhow::ensure!(args.next().is_none(), "unexpected install argument");
    let destination = std::path::absolute(destination)?;
    let bun = std::env::var_os("DIFFR_BUN").unwrap_or_else(|| "bun".into());
    let version = Command::new(&bun).arg("--version").output()
        .context("Bun was not found or could not be run. Install Bun (https://bun.sh) and put it on PATH, or set DIFFR_BUN to its executable. Bun is only needed during installation.")?;
    anyhow::ensure!(
        version.status.success(),
        "Bun --version failed; check your Bun installation"
    );
    run(
        Command::new(if cfg!(windows) { "pnpm.cmd" } else { "pnpm" })
            .current_dir(root.parent().unwrap())
            .args(["--filter", "@diffr/tui...", "install", "--frozen-lockfile"]),
        "Installing TUI dependencies with pnpm",
    )?;
    let artifact = root
        .join("target/tui")
        .join(format!("diffr-tui{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(artifact.parent().unwrap())?;
    run(
        Command::new(&bun)
            .current_dir(root.join("packages/tui"))
            .args([
                "build",
                "--compile",
                "--define",
                if cfg!(target_env = "musl") {
                    "process.env.OPENTUI_LIBC=\"musl\""
                } else {
                    "process.env.OPENTUI_LIBC=\"glibc\""
                },
                "src/main.tsx",
                "--outfile",
            ])
            .arg(&artifact),
        "Compiling diffr-tui",
    )?;
    if with_cli {
        run(
            cargo()
                .current_dir(root)
                .args(["install", "--path", ".", "--locked", "--timings", "--root"])
                .arg(&destination),
            "Installing diffr",
        )?;
    }
    let bin = destination.join("bin");
    std::fs::create_dir_all(&bin)?;
    let installed = bin.join(artifact.file_name().unwrap());
    // Copy then rename so a failed copy cannot truncate the installed executable.
    let staged = bin.join(format!(
        ".diffr-tui-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::copy(&artifact, &staged)?;
    std::fs::rename(&staged, &installed)
        .with_context(|| format!("installing {}", installed.display()))?;
    eprintln!(
        "Installed {}. Ensure {} is on PATH. Bun is not needed at runtime.",
        installed.display(),
        bin.display()
    );
    Ok(())
}

fn build_plugins(root: &Path) -> Result<()> {
    let output = cargo()
        .current_dir(root.join("plugins/workspace"))
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let members = metadata["workspace_members"]
        .as_array()
        .context("workspace members")?;
    let built = cargo()
        // Host coverage/target flags must not change the component build.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_TARGET")
        .current_dir(root.join("plugins/workspace"))
        .args([
            "build",
            "--locked",
            "--release",
            "--workspace",
            "--message-format=json",
        ])
        .output()?;
    anyhow::ensure!(
        built.status.success(),
        "building plugins failed:\n{}\n{}",
        String::from_utf8_lossy(&built.stderr),
        String::from_utf8_lossy(&built.stdout)
    );
    for package in metadata["packages"]
        .as_array()
        .context("workspace packages")?
    {
        if !members.contains(&package["id"]) {
            continue;
        }
        let name = package["name"].as_str().context("package name")?;
        let folder = Path::new(package["manifest_path"].as_str().context("manifest path")?)
            .parent()
            .context("Rust package directory")?
            .parent()
            .context("plugin folder")?;
        // Test-only components have no installable plugin folder.
        if !folder.join("plugin.toml").is_file() {
            continue;
        }
        let artifact = wasm_artifact(&built.stdout, &package["id"])?;
        eprintln!("Built plugin {name}");
        std::fs::copy(&artifact, folder.join("plugin.wasm"))
            .with_context(|| format!("copying {}", artifact.display()))?;
    }
    Ok(())
}

fn wasm_artifact(output: &[u8], package_id: &Value) -> Result<PathBuf> {
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] != "compiler-artifact" || &message["package_id"] != package_id {
            continue;
        }
        for filename in message["filenames"].as_array().into_iter().flatten() {
            if let Some(path) = filename.as_str().map(PathBuf::from) {
                if path
                    .extension()
                    .is_some_and(|extension| extension == "wasm")
                {
                    return Ok(path);
                }
            }
        }
    }
    bail!("Cargo did not report a WASM artifact for {package_id}")
}

/// Build diffr-core for `wasm32-unknown-unknown`, the target a browser runs.
fn build_core_wasm(root: &Path) -> Result<()> {
    wasm_cargo(root, &["build", "--release", "--package", "diffr-core"])
}

/// Run cargo with `args` for `wasm32-unknown-unknown`, wired with the wasm
/// libc shims in `crates/diffr-core/wasm`.
fn wasm_cargo(root: &Path, args: &[&str]) -> Result<()> {
    let target = "wasm32-unknown-unknown";
    let output = cargo()
        .current_dir(root)
        .args(["metadata", "--format-version", "1"])
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let language = metadata["packages"]
        .as_array()
        .context("packages")?
        .iter()
        .find(|package| package["name"] == "tree-sitter-language")
        .context("tree-sitter-language is not a dependency")?;
    let headers = Path::new(
        language["manifest_path"]
            .as_str()
            .context("manifest path")?,
    )
    .parent()
    .context("tree-sitter-language directory")?
    .join("wasm/include");
    let compat = root.join("crates/diffr-core/wasm");
    let libc = compat.join("src");
    let mut hasher = std::hash::DefaultHasher::new();
    for file in [
        "compat.h",
        "include/sys/types.h",
        "include/wchar.h",
        "src/stdio.c",
        "src/stdlib.c",
        "src/string.c",
    ] {
        std::hash::Hash::hash(&std::fs::read(compat.join(file))?, &mut hasher);
    }
    let cflags = format!(
        "-I{} -I{} -include {} -DDIFFR_WASM_COMPAT={:x}",
        headers.display(),
        compat.join("include").display(),
        compat.join("compat.h").display(),
        std::hash::Hasher::finish(&hasher),
    );
    let mut cmd = cargo();
    cmd.current_dir(root)
        .args(args)
        .args(["--target", target, "--config"])
        .arg(format!(
            "target.{target}.tree-sitter-language.wasm-headers={:?}",
            headers.display().to_string()
        ))
        .arg("--config")
        .arg(format!(
            "target.{target}.tree-sitter-language.wasm-src={:?}",
            libc.display().to_string()
        ))
        .env("AR_wasm32_unknown_unknown", llvm_ar()?)
        .env("CFLAGS_wasm32_unknown_unknown", cflags);
    // Prefer Homebrew LLVM clang on macOS if Apple clang lacks wasm32 support.
    if std::env::var_os("CC_wasm32_unknown_unknown").is_none() {
        for candidate in [
            "/opt/homebrew/opt/llvm/bin/clang",
            "/usr/local/opt/llvm/bin/clang",
        ] {
            if Path::new(candidate).is_file() {
                cmd.env("CC_wasm32_unknown_unknown", candidate);
                break;
            }
        }
    }
    run(
        &mut cmd,
        "Running cargo for wasm32-unknown-unknown (needs `rustup target add wasm32-unknown-unknown` and clang)",
    )
}

/// Build diffr-web for the browser (grammar-free, pure Rust, size-optimized)
/// and generate its bindings into `out_dir` (by default `target/diffr-web`).
fn build_web(root: &Path, out_dir: &Path) -> Result<()> {
    run(
        cargo()
            .current_dir(root)
            .args([
                "build",
                "--profile",
                "wasm-release",
                "--package",
                "diffr-web",
                "--target",
                "wasm32-unknown-unknown",
            ]),
        "Building diffr-web for wasm32-unknown-unknown (needs `rustup target add wasm32-unknown-unknown`)",
    )?;
    run(
        Command::new("wasm-bindgen")
            .current_dir(root)
            .args(["--target", "web", "--out-dir"])
            .arg(out_dir)
            .arg("target/wasm32-unknown-unknown/wasm-release/diffr_web.wasm"),
        "Running wasm-bindgen (install it with `cargo install wasm-bindgen-cli --version 0.2.129`)",
    )?;
    // The bindings' client and Web Worker wrapper: loads grammars and parses with web-tree-sitter.
    for file in [
        "index.ts",
        "diffr-web.ts",
        "diffr-web-worker.ts",
        "diffr-web-client.ts",
    ] {
        std::fs::copy(
            root.join("crates/diffr-web/js").join(file),
            out_dir.join(file),
        )?;
    }
    let wasm = out_dir.join("diffr_web_bg.wasm");
    if Command::new("wasm-opt")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        run(
            Command::new("wasm-opt")
                .args([
                    "-Oz",
                    "--enable-bulk-memory",
                    "--enable-nontrapping-float-to-int",
                ])
                .arg(&wasm)
                .arg("-o")
                .arg(&wasm),
            "Optimizing diffr_web_bg.wasm with wasm-opt -Oz",
        )?;
    }
    if Command::new("wasm-tools")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        run(
            Command::new("wasm-tools")
                .args(["strip", "-a"])
                .arg(&wasm)
                .arg("-o")
                .arg(&wasm),
            "Stripping custom sections from diffr_web_bg.wasm",
        )?;
    }
    Ok(())
}

/// Compile every tree-sitter grammar pinned in `crates/diffr-grammars/build.rs`
/// into a standalone `web-tree-sitter`-compatible `.wasm` side module under
/// `out_dir` (by default `target/diffr-web/grammars`).
fn build_grammars_wasm(root: &Path, out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let output = cargo()
        .current_dir(root)
        .args(["metadata", "--format-version", "1"])
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let mut pkg_dirs = std::collections::HashMap::new();
    for package in metadata["packages"].as_array().context("packages")? {
        if let (Some(name), Some(manifest)) =
            (package["name"].as_str(), package["manifest_path"].as_str())
        {
            if let Some(dir) = Path::new(manifest).parent() {
                pkg_dirs.insert(name.to_owned(), dir.to_path_buf());
            }
        }
    }
    let ts_lang_headers = pkg_dirs
        .get("tree-sitter-language")
        .context("tree-sitter-language not found")?
        .join("wasm/include");
    let compat_inc = root.join("crates/diffr-core/wasm/include");
    let compat_h = root.join("crates/diffr-core/wasm/compat.h");
    let clang = find_wasm_clang()?;
    let lld = rust_lld()?;
    let has_strip = Command::new("wasm-tools")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());

    let build_dir = root.join("target/diffr-grammars-wasm-obj");
    std::fs::create_dir_all(&build_dir)?;

    let grammars = parse_grammar_sources(root, &pkg_dirs)?;
    let mut failed = Vec::new();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let queue = std::sync::Mutex::new(grammars.into_iter());
    let errors = std::sync::Mutex::new(Vec::<(String, String)>::new());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let next = { queue.lock().unwrap().next() };
                let Some((sym, src_dir)) = next else { break };
                if let Err(err) = compile_one_grammar_wasm(
                    &clang,
                    &lld,
                    &sym,
                    &src_dir,
                    &ts_lang_headers,
                    &compat_inc,
                    &compat_h,
                    &build_dir,
                    out_dir,
                    has_strip,
                ) {
                    errors.lock().unwrap().push((sym, format!("{err:#}")));
                }
            });
        }
    });

    failed.extend(errors.into_inner().unwrap());
    if !failed.is_empty() {
        for (sym, err) in &failed {
            eprintln!("WARN: {sym}: {err}");
        }
        bail!("{} grammar(s) failed to build for wasm32", failed.len());
    }
    Ok(())
}

fn compile_one_grammar_wasm(
    clang: &Path,
    lld: &Path,
    sym: &str,
    src_dir: &Path,
    ts_lang_headers: &Path,
    compat_inc: &Path,
    shim_h: &Path,
    build_dir: &Path,
    out_dir: &Path,
    has_strip: bool,
) -> Result<()> {
    let mut sources: Vec<PathBuf> = std::fs::read_dir(src_dir)
        .with_context(|| format!("reading {}", src_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("c") | Some("cc") | Some("cpp")
            )
        })
        .collect();
    sources.sort();
    anyhow::ensure!(
        !sources.is_empty(),
        "no C/C++ sources in {}",
        src_dir.display()
    );
    let mut objs = Vec::with_capacity(sources.len());
    for src in &sources {
        let is_cpp = matches!(
            src.extension().and_then(|e| e.to_str()),
            Some("cc") | Some("cpp")
        );
        let obj = build_dir.join(format!(
            "{sym}_{}.o",
            src.file_name().unwrap().to_string_lossy()
        ));
        let mut cmd = Command::new(clang);
        cmd.args([
            "--target=wasm32-unknown-unknown",
            "-fPIC",
            "-fvisibility=hidden",
            "-Os",
            "-fno-exceptions",
        ]);
        if is_cpp {
            cmd.arg("-fno-rtti");
        }
        let out = cmd
            .arg(format!("-I{}", src_dir.display()))
            .arg(format!("-I{}", ts_lang_headers.display()))
            .arg(format!("-I{}", compat_inc.display()))
            .arg("-include")
            .arg(shim_h)
            .arg("-c")
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "clang failed on {}: {}",
            src.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        objs.push(obj);
    }
    let wasm_out = out_dir.join(format!("{sym}.wasm"));
    let link = Command::new(lld)
        .args([
            "-flavor",
            "wasm",
            "--experimental-pic",
            "-shared",
            "--allow-undefined",
            "--no-entry",
        ])
        .arg(format!("--export={sym}"))
        .arg("-o")
        .arg(&wasm_out)
        .args(&objs)
        .output()?;
    anyhow::ensure!(
        link.status.success(),
        "rust-lld failed on {sym}: {}",
        String::from_utf8_lossy(&link.stderr)
    );
    if has_strip {
        let strip = Command::new("wasm-tools")
            .args(["strip", "-d", "^(name|producers|target_features)$"])
            .arg(&wasm_out)
            .arg("-o")
            .arg(&wasm_out)
            .output()?;
        anyhow::ensure!(
            strip.status.success(),
            "wasm-tools strip failed on {sym}: {}",
            String::from_utf8_lossy(&strip.stderr)
        );
    }
    Ok(())
}

/// Parse `PACKAGES` and `VENDORED` from `crates/diffr-grammars/build.rs` so
/// native and WASM grammar builds share a single source of truth.
fn parse_grammar_sources(
    root: &Path,
    pkg_dirs: &std::collections::HashMap<String, PathBuf>,
) -> Result<Vec<(String, PathBuf)>> {
    let build_rs = std::fs::read_to_string(root.join("crates/diffr-grammars/build.rs"))?;
    let mut out = Vec::new();
    let extract_tuples = |section: &str| -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        let mut cur = Vec::new();
        let mut in_paren = false;
        let mut chars = section.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '/' && chars.peek() == Some(&'/') {
                for ch in chars.by_ref() {
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if c == '(' {
                in_paren = true;
                cur.clear();
            } else if c == ')' && in_paren {
                in_paren = false;
                if !cur.is_empty() {
                    rows.push(std::mem::take(&mut cur));
                }
            } else if c == '"' && in_paren {
                let mut s = String::new();
                for ch in chars.by_ref() {
                    if ch == '"' {
                        break;
                    }
                    s.push(ch);
                }
                cur.push(s);
            }
        }
        rows
    };
    let pkg_start = build_rs
        .find("const PACKAGES:")
        .context("PACKAGES not found")?;
    let pkg_end = build_rs[pkg_start..].find("];").context("PACKAGES end")? + pkg_start;
    for row in extract_tuples(&build_rs[pkg_start..pkg_end]) {
        if row.len() == 3 {
            let dir = pkg_dirs
                .get(&row[1])
                .with_context(|| format!("missing package {}", row[1]))?
                .join(&row[2]);
            out.push((row[0].clone(), dir));
        }
    }
    let ven_start = build_rs
        .find("const VENDORED:")
        .context("VENDORED not found")?;
    let ven_end = build_rs[ven_start..].find("];").context("VENDORED end")? + ven_start;
    for row in extract_tuples(&build_rs[ven_start..ven_end]) {
        if row.len() == 2 {
            out.push((row[0].clone(), root.join("vendored_parsers").join(&row[1])));
        }
    }
    Ok(out)
}

fn find_wasm_clang() -> Result<PathBuf> {
    if let Some(cc) = std::env::var_os("CC_wasm32_unknown_unknown") {
        return Ok(PathBuf::from(cc));
    }
    for candidate in [
        "/opt/homebrew/opt/llvm/bin/clang",
        "/usr/local/opt/llvm/bin/clang",
    ] {
        if Path::new(candidate).is_file() {
            return Ok(PathBuf::from(candidate));
        }
    }
    Ok(PathBuf::from("clang"))
}

fn rust_lld() -> Result<PathBuf> {
    let rustc = |args: &[&str]| -> Result<String> {
        let output = Command::new("rustc").args(args).output()?;
        anyhow::ensure!(output.status.success(), "rustc {args:?} failed");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    let sysroot = rustc(&["--print", "sysroot"])?;
    let host = rustc(&["-vV"])?
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
        .context("rustc -vV names no host")?;
    let lld = Path::new(&sysroot)
        .join("lib/rustlib")
        .join(host)
        .join("bin")
        .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX));
    anyhow::ensure!(lld.is_file(), "{} not found", lld.display());
    Ok(lld)
}

/// rustup's `llvm-ar`, from the `llvm-tools` component (or Homebrew LLVM).
fn llvm_ar() -> Result<PathBuf> {
    let rustc = |args: &[&str]| -> Result<String> {
        let output = Command::new("rustc").args(args).output()?;
        anyhow::ensure!(output.status.success(), "rustc {args:?} failed");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    let sysroot = rustc(&["--print", "sysroot"])?;
    let host = rustc(&["-vV"])?
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
        .context("rustc -vV names no host")?;
    let ar = Path::new(&sysroot)
        .join("lib/rustlib")
        .join(host)
        .join("bin")
        .join(format!("llvm-ar{}", std::env::consts::EXE_SUFFIX));
    if ar.is_file() {
        return Ok(ar);
    }
    for candidate in [
        "/opt/homebrew/opt/llvm/bin/llvm-ar",
        "/usr/local/opt/llvm/bin/llvm-ar",
    ] {
        if Path::new(candidate).is_file() {
            return Ok(PathBuf::from(candidate));
        }
    }
    bail!(
        "{} not found; install it with `rustup component add llvm-tools`",
        ar.display()
    );
}

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let task = std::env::args().nth(1).unwrap_or_default();
    match task.as_str() {
        "install" => install(root, true),
        "install-tui" => install(root, false),
        "build-plugins" => build_plugins(root),
        "build-core-wasm" => build_core_wasm(root),
        "build-web" => {
            let out_dir = match std::env::args().nth(2).as_deref() {
                Some("--out-dir") => PathBuf::from(
                    std::env::args()
                        .nth(3)
                        .context("--out-dir needs a directory")?,
                ),
                Some(other) => bail!("unexpected argument {other}"),
                None => root.join("target/diffr-web"),
            };
            build_web(root, &out_dir)
        }
        "build-grammars-wasm" => {
            let out_dir = match std::env::args().nth(2).as_deref() {
                Some("--out-dir") => PathBuf::from(
                    std::env::args()
                        .nth(3)
                        .context("--out-dir needs a directory")?,
                ),
                Some(other) => bail!("unexpected argument {other}"),
                None => root.join("target/diffr-web/grammars"),
            };
            build_grammars_wasm(root, &out_dir)
        }
        "wasm" => {
            let args: Vec<String> = std::env::args().skip(2).collect();
            wasm_cargo(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
        }
        "test-plugins" => {
            build_plugins(root)?;
            let status = cargo()
                .current_dir(root)
                .args([
                    "test",
                    "--locked",
                    "--bin",
                    "diffr",
                    "--test",
                    "wasm",
                    "--test",
                    "wasm_concurrency",
                ])
                .status()?;
            anyhow::ensure!(status.success(), "plugin tests failed");
            Ok(())
        }
        _ => bail!("usage: cargo xtask <install|install-tui|build-plugins|build-core-wasm|build-web [--out-dir DIR]|wasm|test-plugins>"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_the_reported_artifact_for_the_requested_package() {
        let output =
            br#"{"reason":"compiler-artifact","package_id":"other","filenames":["other.wasm"]}
{"reason":"compiler-artifact","package_id":"mine","filenames":["some/custom_name.wasm"]}
"#;
        assert_eq!(
            wasm_artifact(output, &Value::from("mine")).unwrap(),
            PathBuf::from("some/custom_name.wasm")
        );
        assert!(wasm_artifact(output, &Value::from("missing")).is_err());
    }
}
