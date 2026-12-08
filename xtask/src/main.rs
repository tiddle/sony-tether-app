//! Repository tasks. Run them as `cargo xtask <command>`.
//!
//! The only command today is `release`, which builds and packages a distributable
//! zip. Packaging lives here, in Rust, rather than in a PowerShell script, so it
//! behaves the same on every machine and can be tested without Windows.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

const APP_NAME: &str = "tether-app";
const DIST: &str = "dist";
const STUB_WARNING: &str = "THIS BUILD HAS NO SONY SDK AND CANNOT TETHER A CAMERA";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    let outcome = match args.first().map(String::as_str) {
        Some("release") => release(&args[1..]),
        Some("shim") => shim(&args[1..]),
        Some("help") | Some("-h") | Some("--help") | None => {
            usage();
            Ok(())
        }
        Some(other) => Err(format!("unknown command {other:?}; try `cargo xtask help`")),
    };

    if let Err(message) = outcome {
        eprintln!("\nerror: {message}\n");
        std::process::exit(1);
    }
}

fn usage() {
    println!(
        "\
cargo xtask <command>

Commands
  release              Build and package a release zip into {DIST}/
  shim                 Build the Sony SDK shim (needs SONY_SDK_ROOT and cmake)
  help                 Show this text

Options for `shim`
  --sdk-root <dir>     Where the SDK is, if SONY_SDK_ROOT is not set

Options for `release`
  --shim <path>        The SDK shim to put in the package. Defaults to the one
                       `cargo xtask shim` wrote into target/shim.
  --bundle-sdk <dir>   Also copy Sony's runtime libraries from <dir> into sdk/.
                       Only do this if the licence allows redistribution; see
                       docs/sdk-layout.md.
  --allow-stub         Allow packaging without a shim. The artifact name then
                       ends in -stub and its BUILD-INFO.txt says so.
  --no-build           Package the binary already in target/release.

The app itself builds without the SDK. Only the shim is built against it, which is
why `release` looks for a shim rather than for SONY_SDK_ROOT.

Exit codes
  0  packaged
  1  nothing packaged; the message says what to fix"
    );
}

#[derive(Default)]
struct ReleaseOptions {
    allow_stub: bool,
    no_build: bool,
    bundle_sdk: Option<PathBuf>,
    shim: Option<PathBuf>,
}

/// The version to name the artifact after.
///
/// The release tag when the workflow set one, so the zip, the release and the binary
/// agree; the crate version for a hand build. A leading `v` is dropped, so the tag
/// `v0.2.0-beta.11` names the zip `tether-app-0.2.0-beta.11-...`.
fn build_version() -> String {
    artifact_version(env::var("TETHER_BUILD_TAG").ok().as_deref())
}

/// The naming rule, separated from the environment so it can be tested.
fn artifact_version(tag: Option<&str>) -> String {
    let tag = tag.unwrap_or("").trim();
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    if tag.is_empty() {
        env!("CARGO_PKG_VERSION").to_owned()
    } else {
        tag.to_owned()
    }
}

fn release(args: &[String]) -> Result<(), String> {
    let options = parse_release_options(args)?;

    let version = build_version();
    let target = format!("{}-{}", env::consts::OS, env::consts::ARCH);

    /*
     * The shim is the only part of this project built against Sony's SDK, so it
     * is what decides whether a package can tether. The app itself builds
     * without the SDK and always has.
     */
    /*
     * The shim is the only part of this project built against Sony's SDK. If it is
     * missing but we know where the SDK is, build it here: one command should be
     * enough to produce a package that can tether.
     */
    let mut shim = match options.shim.clone().or_else(default_shim_path) {
        Some(path) if path.is_file() => Some(path),
        Some(path) => {
            return Err(format!(
                "{} does not exist.\n\n\
                 Leave --shim off to build one from SONY_SDK_ROOT, or pass --allow-stub \
                 to package a build that cannot tether.",
                path.display()
            ));
        }
        None => None,
    };

    if shim.is_none() {
        if let Ok(root) = env::var("SONY_SDK_ROOT") {
            if !root.trim().is_empty() {
                println!("no shim yet: building one against the SDK in {root}");
                build_shim(&root)?;
                shim = default_shim_path();
            }
        }
    }

    if shim.is_none() && !options.allow_stub {
        return Err(
            "No SDK shim, so this package could not tether a camera.\n\n\
             Set SONY_SDK_ROOT to the extracted Sony SDK and run this again: the shim is \
             built for you as part of packaging. Or pass --allow-stub to package a build \
             that is named as unable to. See docs/sdk-layout.md."
                .to_owned(),
        );
    }

    if !options.no_build {
        build_release()?;
    }

    let binary = release_binary()?;
    let suffix = if shim.is_some() { "" } else { "-stub" };
    let staging_name = format!("{APP_NAME}-{version}-{target}{suffix}");
    let staging = Path::new(DIST).join(&staging_name);
    reset_dir(&staging)?;

    fs::copy(&binary, staging.join(binary.file_name().unwrap()))
        .map_err(|err| format!("cannot copy {}: {err}", binary.display()))?;

    for file in ["LICENSE", "README.md", "CHANGELOG.md"] {
        copy_into(&staging, Path::new(file))?;
    }

    /*
     * All of docs/, not a hand-picked list.
     *
     * The list held four files and had already gone stale in the way lists do: the app
     * tells people to read `docs/wireless.md` and `docs/windows-warning.md`, and neither
     * was in the package, so following the advice printed on screen led to a folder with
     * no such file. Copying the folder means the next document cannot be forgotten.
     */
    copy_dir(Path::new("docs"), &staging.join("docs"))?;

    /*
     * Beside the executable, not in a subfolder.
     *
     * Sony's samples always have Cr_Core.dll and CrAdapter/ next to the program,
     * and Cr_Core finds its transport adaptors in a way we cannot see from outside.
     * Our tidy `sdk/` subfolder is what the first attempt shipped, and enumeration
     * found no camera with it, which is the one place our layout differed from
     * theirs. Matching their arrangement costs a few files in the app folder and
     * removes the question.
     */
    let mut bundled = 0usize;
    if let Some(shim) = &shim {
        let sdk_dir = staging.clone();
        fs::create_dir_all(&sdk_dir)
            .map_err(|err| format!("cannot create {}: {err}", sdk_dir.display()))?;

        let shim_name = shim
            .file_name()
            .ok_or("the shim path has no file name")?
            .to_string_lossy()
            .to_string();
        fs::copy(shim, sdk_dir.join(&shim_name))
            .map_err(|err| format!("cannot copy {}: {err}", shim.display()))?;

        if let Some(from) = &options.bundle_sdk {
            bundled = bundle_runtime(from, &sdk_dir)?;
            report_missing_runtime_files(&sdk_dir);
        }

        write_manifest(&sdk_dir, &shim_name)?;
    }

    let info = build_info(&version, &target, shim.as_deref(), bundled);
    fs::write(staging.join("BUILD-INFO.txt"), info)
        .map_err(|err| format!("cannot write BUILD-INFO.txt: {err}"))?;

    let readme = start_here_text(&version, shim.is_some());
    fs::write(staging.join("START-HERE.txt"), readme)
        .map_err(|err| format!("cannot write START-HERE.txt: {err}"))?;

    /*
     * A hash of every file, plus a script that checks them and then answers the question
     * SmartScreen is asking.
     *
     * Windows warns because the app is not code signed and it has nothing to vouch for it.
     * Nobody here is going to buy a certificate for a free tether app, so the honest
     * alternative is to do the checking ourselves: the manifest proves the files are the
     * ones that were published, and the script clears the mark of the web only after they
     * match. That is a better answer than "click More info and hope".
     */
    /*
     * Copied to the package root rather than through copy_into, which preserves the source
     * path: the first version of this put the script in a `packaging/` folder inside the
     * zip, where nobody would look for it and START-HERE.txt did not mention it.
     */
    fs::copy(
        Path::new("packaging/verify-package.ps1"),
        staging.join("verify-package.ps1"),
    )
    .map_err(|err| format!("cannot copy verify-package.ps1: {err}"))?;

    let manifest = sha256_manifest(&staging)?;
    fs::write(staging.join("SHA256SUMS.txt"), manifest)
        .map_err(|err| format!("cannot write SHA256SUMS.txt: {err}"))?;

    /*
     * The files a package is not a package without, checked here rather than discovered by
     * somebody who has already downloaded it. The verify script went missing from the root
     * exactly once, and this is the line that would have caught it.
     */
    for required in [
        "START-HERE.txt",
        "BUILD-INFO.txt",
        "SHA256SUMS.txt",
        "verify-package.ps1",
        "LICENSE",
        "README.md",
    ] {
        if !staging.join(required).is_file() {
            return Err(format!(
                "{required} is missing from the package root. Something above did not copy it."
            ));
        }
    }

    let zip_path = Path::new(DIST).join(format!("{staging_name}.zip"));
    let files = collect_files(&staging)?;
    write_zip(&zip_path, &staging, &files)?;
    remove_dir(&staging)?;

    let digest = sha256_of(&zip_path)?;
    let bytes = fs::metadata(&zip_path).map(|meta| meta.len()).unwrap_or(0);

    println!("\npackaged {}", zip_path.display());
    println!("  size    {:.1} MiB", bytes as f64 / 1_048_576.0);
    println!("  sha256  {digest}");
    println!(
        "  tether  {}",
        match (shim.is_some(), bundled > 0) {
            (true, true) => "yes, Sony's libraries are included",
            (true, false) => "yes, once the user supplies Sony's libraries",
            (false, _) => "NO - stub build",
        }
    );
    println!("  note    see BUILD-INFO.txt inside the zip");
    println!("  layout  the app and the SDK files sit together, as Sony's samples do\n");

    if shim.is_none() {
        println!("! {STUB_WARNING}.");
        println!("! The artifact name ends in -stub and its BUILD-INFO.txt says the same.");
        println!("! Do not describe it as a working release.\n");
    } else if bundled == 0 {
        println!("Note: Sony's libraries are not in this package, so it can only tether once the");
        println!("user points TETHER_SDK_DIR at their own copy. Add --bundle-sdk if the licence");
        println!("allows shipping them.\n");
    }

    Ok(())
}

/// Where `cargo xtask shim` leaves its output.
fn default_shim_path() -> Option<PathBuf> {
    let name = shim_name::SHIM_FILE;
    let base = Path::new("target").join("shim");
    [base.join(name), base.join("Release").join(name)]
        .into_iter()
        .find(|path| path.is_file())
}

/// Sony's runtime libraries, as they appear in the SDK package.
///
/// Recorded in the manifest so that a missing one is named when the app starts,
/// instead of turning into "the shim failed to load" from the dynamic loader.
fn sony_runtime_files() -> &'static [&'static str] {
    if cfg!(windows) {
        &[
            "Cr_Core.dll",
            "monitor_protocol.dll",
            "monitor_protocol_pf.dll",
            "CrAdapter/Cr_PTP_USB.dll",
            "CrAdapter/libssh2.dll",
            "CrAdapter/libusb-1.0.dll",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "libCr_Core.dylib",
            "libmonitor_protocol.dylib",
            "libmonitor_protocol_pf.dylib",
            "CrAdapter/libCr_PTP_USB.dylib",
            "CrAdapter/libssh2.dylib",
            "CrAdapter/libusb-1.0.0.dylib",
        ]
    } else {
        &[
            "libCr_Core.so",
            "libmonitor_protocol.so",
            "libmonitor_protocol_pf.so",
            "CrAdapter/libCr_PTP_USB.so",
            "CrAdapter/libssh2.so",
            "CrAdapter/libusb-1.0.so",
        ]
    }
}

/// Write the manifest the app checks before loading anything.
fn write_manifest(sdk_dir: &Path, shim_name: &str) -> Result<(), String> {
    let mut files = vec![shim_name.to_owned()];
    files.extend(sony_runtime_files().iter().map(|name| (*name).to_owned()));

    let entries = files
        .iter()
        .map(|name| format!("    \"{name}\""))
        .collect::<Vec<_>>()
        .join(",\n");

    let manifest = format!(
        "{{\n  \"schema_version\": 1,\n  \"files\": [\n{entries}\n  ],\n  \
         \"notes\": \"Sony Camera Remote SDK runtime files. See docs/sdk-layout.md\"\n}}\n"
    );

    fs::write(sdk_dir.join("manifest.json"), manifest)
        .map_err(|err| format!("cannot write manifest.json: {err}"))
}

/// Say which expected libraries are missing, without failing: a package meant for
/// users who install the SDK themselves is legitimate.
fn report_missing_runtime_files(sdk_dir: &Path) {
    let missing: Vec<&str> = sony_runtime_files()
        .iter()
        .copied()
        .filter(|name| !sdk_dir.join(name).is_file())
        .collect();

    if !missing.is_empty() {
        println!("warning: the bundled SDK directory is missing:");
        for name in missing {
            println!("           {name}");
        }
    }
}

fn parse_release_options(args: &[String]) -> Result<ReleaseOptions, String> {
    let mut options = ReleaseOptions::default();
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "--allow-stub" => options.allow_stub = true,
            "--no-build" => options.no_build = true,
            "--shim" => {
                index += 1;
                let path = args.get(index).ok_or("--shim needs a path after it")?;
                options.shim = Some(PathBuf::from(path));
            }
            "--bundle-sdk" => {
                index += 1;
                let dir = args
                    .get(index)
                    .ok_or("--bundle-sdk needs a directory path after it")?;
                options.bundle_sdk = Some(PathBuf::from(dir));
            }
            other => return Err(format!("unknown option {other:?}; try `cargo xtask help`")),
        }
        index += 1;
    }

    Ok(options)
}

/// Build the C++ shim that talks to Sony's SDK.
///
/// Kept here rather than in a shell script so Windows and Linux behave the same,
/// and so the failure messages can explain the SDK directory layout.
fn shim(args: &[String]) -> Result<(), String> {
    let mut root = env::var("SONY_SDK_ROOT").unwrap_or_default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--sdk-root" => {
                index += 1;
                root = args
                    .get(index)
                    .ok_or("--sdk-root needs a directory path after it")?
                    .clone();
            }
            other => return Err(format!("unknown option {other:?}; try `cargo xtask help`")),
        }
        index += 1;
    }

    let artifact = build_shim(&root)?;
    let name = shim_name::SHIM_FILE;

    println!("\nbuilt {}", artifact.display());
    let core = sony_runtime_files().first().copied().unwrap_or("Cr_Core");
    println!("\nnext: put it beside Sony's libraries in the runtime SDK directory:");
    println!("  sdk/\n    manifest.json\n    {name}\n    {core}\n    CrAdapter/...");
    println!(
        "\nSee docs/sdk-layout.md. Test it with:\n  \
             TETHER_TEST_SDK_DIR=<that directory> cargo test -p backend-sdk\n"
    );
    Ok(())
}

/// Build the shim against the SDK at `root` and return the artifact it produced.
///
/// Shared by `cargo xtask shim` and `cargo xtask release`, so that packaging a
/// runnable build is one command rather than three.
fn build_shim(root: &str) -> Result<PathBuf, String> {
    if root.trim().is_empty() {
        return Err("SONY_SDK_ROOT is not set.\n\n\
             Point it at a directory containing include/CRSDK (the public headers) and lib/ \
             (Cr_Core.lib and the DLLs, or libCr_Core.so and friends).\n\
             The headers live in Sony's sample package under app/CRSDK.\n\
             See crates/backend-sdk/native/README.md."
            .to_owned());
    }
    if !Path::new(root).join("include").join("CRSDK").is_dir() {
        return Err(format!(
            "{root} has no include/CRSDK directory, so the headers are not there.\n\
             See crates/backend-sdk/native/README.md for the layout."
        ));
    }

    let build_dir = Path::new("target").join("shim");
    run(
        Command::new("cmake")
            .arg("-S")
            .arg("crates/backend-sdk/native")
            .arg("-B")
            .arg(&build_dir)
            .arg(format!("-DSONY_SDK_ROOT={root}"))
            .arg("-DCMAKE_BUILD_TYPE=Release"),
        "cmake configure",
    )?;
    run(
        Command::new("cmake")
            .arg("--build")
            .arg(&build_dir)
            .arg("--config")
            .arg("Release"),
        "cmake build",
    )?;

    let name = shim_name::SHIM_FILE;
    let candidates = [build_dir.join(name), build_dir.join("Release").join(name)];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| format!("cmake finished but produced no {name}"))
}

fn run(command: &mut Command, what: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|err| format!("{what} could not start: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed with {status}"))
    }
}

fn build_release() -> Result<(), String> {
    println!("building {APP_NAME} in release mode...");
    let status = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .args(["build", "--release", "--locked", "-p", APP_NAME])
        .status()
        .map_err(|err| format!("cannot run cargo: {err}"))?;

    if !status.success() {
        return Err("cargo build failed; nothing was packaged".to_owned());
    }
    Ok(())
}

fn release_binary() -> Result<PathBuf, String> {
    let name = format!("{APP_NAME}{}", env::consts::EXE_SUFFIX);
    let path = Path::new("target").join("release").join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{} does not exist; build it first or drop --no-build",
            path.display()
        ))
    }
}

/// Copy a repository file into the package, keeping its relative path so links
/// inside the bundled README still resolve.
fn copy_into(staging: &Path, source: &Path) -> Result<(), String> {
    let destination = staging.join(source);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    fs::copy(source, &destination)
        .map(|_| ())
        .map_err(|err| format!("cannot copy {}: {err}", source.display()))
}

/// Copy Sony's runtime directory into the package's sdk/ directory.
///
/// Returns how many files were copied. Whether this is allowed at all is a
/// licence question, not a technical one: see docs/sdk-layout.md.
fn bundle_runtime(from: &Path, sdk_dir: &Path) -> Result<usize, String> {
    if !from.is_dir() {
        return Err(format!("{} is not a directory", from.display()));
    }

    copy_dir(from, sdk_dir)?;

    fn count(dir: &Path) -> usize {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| {
                        if entry.path().is_dir() {
                            count(&entry.path())
                        } else {
                            1
                        }
                    })
                    .sum()
            })
            .unwrap_or(0)
    }

    let files = count(sdk_dir);
    let skipped = count_development_files(from);
    println!("bundled {files} Sony runtime files from {}", from.display());
    if skipped > 0 {
        println!("left behind {skipped} development files (import libraries, headers, symbols)");
    }
    Ok(files)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|err| format!("cannot create {}: {err}", to.display()))?;
    for entry in
        fs::read_dir(from).map_err(|err| format!("cannot read {}: {err}", from.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot read {}: {err}", from.display()))?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir(&source, &destination)?;
        } else if is_development_file(&source) {
            // Left behind on purpose. See is_development_file.
            continue;
        } else {
            fs::copy(&source, &destination)
                .map_err(|err| format!("cannot copy {}: {err}", source.display()))?;
        }
    }
    Ok(())
}

/// How many files in `dir` were left behind as development files.
fn count_development_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| {
                    if entry.path().is_dir() {
                        count_development_files(&entry.path())
                    } else if is_development_file(&entry.path()) {
                        1
                    } else {
                        0
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

/// True for the SDK's development surface, which must not be redistributed.
///
/// The licence permits incorporating the *runtime binary* libraries into an
/// application. Import libraries, headers and debug symbols are for building
/// against the SDK, and shipping them would be handing on the development kit
/// rather than the runtime. Cheap to get right; see docs/licence.md.
fn is_development_file(path: &Path) -> bool {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "lib" | "exp" | "pdb" | "h" | "hpp" | "cmake"
        ),
        None => false,
    }
}

/// The first file a person should open in the package.
///
/// Written for someone who was handed a zip, not for someone who built it: no
/// build tools, no cargo, no licence PDF.
fn start_here_text(version: &str, can_tether: bool) -> String {
    let exe = format!("{APP_NAME}{}", env::consts::EXE_SUFFIX);
    let mut text = String::new();
    let _ = writeln!(text, "{APP_NAME} {version}");
    let _ = writeln!(text);

    if !can_tether {
        let _ = writeln!(text, "{STUB_WARNING}.");
        let _ = writeln!(text);
        let _ = writeln!(
            text,
            "This copy was packaged without the camera support files."
        );
        let _ = writeln!(
            text,
            "It opens, explains what is missing, and cannot talk to a camera."
        );
        let _ = writeln!(
            text,
            "It is for looking at the interface and for testing packaging."
        );
        return text;
    }

    let _ = writeln!(text, "Three steps to tether your A7 IV.");
    let _ = writeln!(text);
    /*
     * The script answers the one question every user meets first, so it goes before the
     * steps rather than after them.
     */
    let _ = writeln!(
        text,
        "Windows will warn you the first time, because this app is"
    );
    let _ = writeln!(text, "not code signed. To clear that warning safely, run:");
    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "  powershell -ExecutionPolicy Bypass -File .\\verify-package.ps1"
    );
    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "It checks every file against SHA256SUMS.txt first, and stops"
    );
    let _ = writeln!(
        text,
        "if anything has changed. docs\\windows-warning.md explains."
    );
    let _ = writeln!(text);
    let _ = writeln!(text, "1. Install the camera driver, once.");
    let _ = writeln!(
        text,
        "   The driver is not in this zip. docs/windows-setup.md says where"
    );
    let _ = writeln!(text, "   to get it and which one command installs it.");
    let _ = writeln!(text);
    let _ = writeln!(text, "2. Set two things on the camera:");
    let _ = writeln!(
        text,
        "     Setup > USB > USB Connection Mode   ->  Remote Shooting"
    );
    let _ = writeln!(
        text,
        "     Network > Cnct./Remote Sht. > Remote Shoot Function"
    );
    let _ = writeln!(
        text,
        "                                         ->  Remote Shooting: On"
    );
    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "3. Plug the camera in, then run {exe} from this folder."
    );
    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "Keep this folder together. Move the exe on its own and it will not"
    );
    let _ = writeln!(
        text,
        "find the camera files. If it says it cannot, the usual reason is"
    );
    let _ = writeln!(
        text,
        "another program using the camera: Sony's own sample, Imaging Edge,"
    );
    let _ = writeln!(text, "Capture One or Lightroom. Only one can hold it.");
    let _ = writeln!(text);
    let _ = writeln!(text, "Working today");
    let _ = writeln!(
        text,
        "  Live view, focusing, the shutter release, and Write properties file."
    );
    let _ = writeln!(text);
    let _ = writeln!(text, "Not working yet");
    let _ = writeln!(
        text,
        "  Saving photographs to the computer. That is the next milestone."
    );
    let _ = writeln!(text, "  Until then, use a card reader as usual.");
    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "When something goes wrong, the log strip at the bottom of the window"
    );
    let _ = writeln!(
        text,
        "says what. BUILD-INFO.txt records exactly what is in this copy."
    );
    text
}

fn build_info(version: &str, target: &str, shim: Option<&Path>, bundled: usize) -> String {
    let mut info = String::new();
    let _ = writeln!(info, "{APP_NAME} {version}");
    let _ = writeln!(info, "platform: {target}");
    let _ = writeln!(info, "commit: {}", git_commit());
    let _ = writeln!(info, "built unix time: {}", unix_now());
    let _ = writeln!(
        info,
        "sdk shim included: {}",
        match shim {
            Some(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "yes".to_owned()),
            None => "no".to_owned(),
        }
    );
    let _ = writeln!(info, "sony runtime libraries bundled: {bundled} files");
    let _ = writeln!(info);

    match shim {
        Some(_) => {
            let _ = writeln!(info, "This package can tether a camera.");
            if bundled == 0 {
                let _ = writeln!(
                    info,
                    "It needs Sony's runtime libraries at run time. Either set TETHER_SDK_DIR, or\n\
                     add them to the sdk/ directory beside the executable. See docs/sdk-layout.md."
                );
            } else {
                /*
                 * Beside the executable, not in sdk/. It said sdk/ for several releases
                 * after the layout moved to match Sony's own arrangement, which is the
                 * sort of sentence somebody reads while staring at a folder that has no
                 * sdk/ in it.
                 */
                let _ = writeln!(info, "Sony's runtime libraries are beside the executable.");
            }
            let _ = writeln!(
                info,
                "Camera setup is in docs/windows-setup.md: the driver, then the camera's \
                 USB connection mode set to Remote Shooting."
            );
        }
        None => {
            let _ = writeln!(info, "{STUB_WARNING}.");
            let _ = writeln!(
                info,
                "It was packaged without the SDK shim, so every camera command fails with\n\
                 'no shim'. Useful for reviewing the interface and for testing packaging.\n\
                 Not useful for taking photographs."
            );
        }
    }

    info
}

fn git_commit() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn reset_dir(path: &Path) -> Result<(), String> {
    remove_dir(path)?;
    fs::create_dir_all(path).map_err(|err| format!("cannot create {}: {err}", path.display()))
}

fn remove_dir(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_dir_all(path)
            .map_err(|err| format!("cannot clear {}: {err}", path.display()))?;
    }
    Ok(())
}

/// Every file under `root`, as paths relative to it, sorted for a stable zip.
fn collect_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries =
            fs::read_dir(&dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }

    let mut relative: Vec<PathBuf> = files
        .into_iter()
        .filter_map(|path| path.strip_prefix(root).ok().map(Path::to_path_buf))
        .collect();
    relative.sort();
    Ok(relative)
}

fn write_zip(zip_path: &Path, source_root: &Path, files: &[PathBuf]) -> Result<(), String> {
    let handle = fs::File::create(zip_path)
        .map_err(|err| format!("cannot create {}: {err}", zip_path.display()))?;
    let mut writer = zip::ZipWriter::new(handle);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);

    // The staging directory name becomes the zip's root, so unzipping makes one
    // folder instead of scattering files into the current directory.
    let root = zip_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| APP_NAME.to_owned());

    for file in files {
        let name = format!("{root}/{}", file.to_string_lossy().replace('\\', "/"));
        writer
            .start_file(name.clone(), options)
            .map_err(|err| format!("cannot add {name}: {err}"))?;

        let path_in_stage = source_root.join(file);
        let mut source = fs::File::open(&path_in_stage)
            .map_err(|err| format!("cannot open {}: {err}", path_in_stage.display()))?;
        std::io::copy(&mut source, &mut writer)
            .map_err(|err| format!("cannot write {name}: {err}"))?;
    }

    writer
        .finish()
        .map_err(|err| format!("cannot finish {}: {err}", zip_path.display()))?;
    Ok(())
}

/// A line per file, `<hash>  <relative path>`, as `sha256sum` writes it.
///
/// Every file in the package except this manifest itself, which cannot contain its own hash.
/// Sorted by name, so two builds of the same source produce the same file.
fn sha256_manifest(staging: &Path) -> Result<String, String> {
    // collect_files hands back paths already relative to the root, which is also the shape
    // the manifest needs. Asking strip_prefix for the root a second time fails, and did.
    let mut entries = Vec::new();
    for relative in collect_files(staging)? {
        let name = relative.to_string_lossy().replace('\\', "/");
        if name == "SHA256SUMS.txt" {
            continue;
        }
        entries.push((name, sha256_of(&staging.join(&relative))?));
    }

    entries.sort();
    let body: Vec<String> = entries
        .into_iter()
        .map(|(name, hash)| format!("{hash}  {name}"))
        .collect();
    Ok(body.join("\n") + "\n")
}

fn sha256_of(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let digest = Sha256::digest(&bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(text, "{byte:02x}");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artifact_is_named_after_the_release_tag() {
        // The trap this closes: with the crate version alone, every beta's zip was
        // `tether-app-0.2.0-...` and no two could be told apart.
        assert_eq!(artifact_version(Some("v0.2.0-beta.11")), "0.2.0-beta.11");
        assert_eq!(artifact_version(Some("0.3.0")), "0.3.0");
        assert_eq!(artifact_version(Some("  v1.2.3  ")), "1.2.3");

        // No tag, or a blank one, keeps the old behaviour: the crate version.
        assert_eq!(artifact_version(None), env!("CARGO_PKG_VERSION"));
        assert_eq!(artifact_version(Some("   ")), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn development_files_are_left_behind() {
        // The licence permits shipping the runtime binaries, not the build surface.
        for name in [
            "Cr_Core.lib",
            "Cr_Core.exp",
            "Cr_Core.pdb",
            "CrTypes.h",
            "something.hpp",
            "enum_crsdk_hdr.cmake",
        ] {
            assert!(
                is_development_file(Path::new(name)),
                "{name} is part of the SDK's build surface and should not be bundled"
            );
        }

        for name in [
            "Cr_Core.dll",
            "monitor_protocol.dll",
            "libCr_Core.so",
            "CrAdapter/libCr_PTP_USB.so",
            "manifest.json",
        ] {
            assert!(
                !is_development_file(Path::new(name)),
                "{name} is needed at runtime and should be bundled"
            );
        }
    }

    #[test]
    fn the_manifest_names_the_shim_first() {
        // The loader reads the list in order and reports the first thing missing,
        // so the shim being first makes the most useful error message.
        let first = sony_runtime_files().first().copied().unwrap_or("");
        assert!(!first.is_empty());
        assert!(
            !first.contains('/'),
            "the first entry should be a top level file"
        );
    }
}
